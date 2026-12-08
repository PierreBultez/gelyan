import { CdkDrag, CdkDragHandle, CdkDropList, type CdkDragDrop, moveItemInArray } from '@angular/cdk/drag-drop';
import { Component, computed, DOCUMENT, effect, inject, input, signal, untracked } from '@angular/core';
import { MatButtonModule } from '@angular/material/button';
import { MatCheckboxModule } from '@angular/material/checkbox';
import { MatFormFieldModule } from '@angular/material/form-field';
import { MatInputModule } from '@angular/material/input';
import { MatSlideToggleModule } from '@angular/material/slide-toggle';
import { MatSnackBar } from '@angular/material/snack-bar';
import { Router, RouterLink } from '@angular/router';
import {
  type AdminAttributeDefinitionDto,
  type AdminAttributeOptionDto,
  type AdminAttributeSetDto,
  type AdminProductDetailDto,
  type AdminScopeStoreDto,
  type GenerateVariantsRequestDto,
  type GeneratedVariantStatusDto,
  type OptionSwatchTypeDto,
  type ProductVisibilityDto,
  type VariantGenerationOverrideDto,
  type VariantImageRuleDto,
  type VariantPriceRuleDto,
  type VariantProductTypeDto,
  type VariantStockRuleDto,
  type VariantWeightRuleDto,
  GelyanAPIService,
} from '@gelyan/sdk-angular';
import { firstValueFrom } from 'rxjs';

import { optionCatalogCode } from '../core/admin-catalog-code';
import { normalizeAdminDecimal } from '../core/admin-decimal';
import { adminProblemCode, translateAdminApiError } from '../core/admin-error';
import { AdminScopeService } from '../core/admin-scope.service';
import {
  frenchCatalogLabel,
  PRODUCT_VISIBILITY_LABELS,
  swatchDisplayModeLabel,
} from '../core/admin-status-labels';
import { ConfirmActionService } from '../core/confirm-action.service';
import type { HasUnsavedChanges } from '../core/unsaved-changes.guard';
import { AdminAlertComponent } from '../ui/admin-alert.component';
import { AdminIconComponent } from '../ui/admin-icon.component';
import { AdminStatusBadgeComponent } from '../ui/admin-status-badge.component';

const MAX_AXES = 4;
const MAX_VARIANTS = 200;

const MEDIA_ROLE_LABELS: Readonly<Record<string, string>> = {
  main: 'Image principale',
  gallery: 'Galerie',
  thumbnail: 'Miniature',
};

interface PreviewRow {
  readonly key: string;
  readonly combination: Readonly<Record<string, string>>;
  readonly existing: boolean;
  readonly existingSku: string | null;
  readonly defaultSku: string;
  readonly defaultName: string;
  readonly defaultPrice: string;
  readonly defaultStock: string;
}

interface RowEdit {
  skip?: boolean;
  sku?: string;
  name?: string;
  price?: string;
  stock?: string;
}

interface InlineOptionDraft {
  label: string;
  code: string;
  codeEdited: boolean;
  swatchType: OptionSwatchTypeDto;
  swatchHex: string;
  swatchText: string;
  imageFile: File | null;
  saving: boolean;
  error: string;
}

function sanitizeSkuSegment(code: string): string {
  return code.toUpperCase().replace(/[^A-Z0-9._-]+/g, '-').replace(/^-+|-+$/g, '') || 'OPT';
}

function combinationKey(combination: Readonly<Record<string, string>>, axes: readonly AdminAttributeDefinitionDto[]): string {
  return [...axes]
    .sort((a, b) => a.id.localeCompare(b.id))
    .map((axis) => `${axis.code}=${combination[axis.code] ?? ''}`)
    .join('|');
}

function ruleOptionKey(axisId: string, optionCode: string): string {
  return `${axisId}:${optionCode}`;
}

function parsePositiveDecimal(raw: string): string | null {
  const normalized = normalizeAdminDecimal(raw, { maxFractionDigits: 4 });
  if (!normalized || !/[1-9]/.test(normalized) || normalized.startsWith('-')) return null;
  return normalized;
}

function parseNonNegativeDecimal(raw: string): string | null {
  const normalized = normalizeAdminDecimal(raw, { maxFractionDigits: 4 });
  if (!normalized || normalized.startsWith('-')) return null;
  return normalized;
}

function parsePositiveInt(raw: string): number | null {
  const trimmed = raw.trim();
  if (!/^\d+$/.test(trimmed)) return null;
  const parsed = Number.parseInt(trimmed, 10);
  return parsed > 0 ? parsed : null;
}

function cartesian<T>(arrays: readonly (readonly T[])[]): T[][] {
  if (!arrays.length) return [];
  return arrays.reduce<T[][]>(
    (acc, curr) => acc.flatMap((prefix) => curr.map((item) => [...prefix, item])),
    [[]],
  );
}

@Component({
  selector: 'gelyan-admin-variant-wizard-page',
  imports: [
    AdminAlertComponent, AdminIconComponent, AdminStatusBadgeComponent,
    CdkDrag, CdkDragHandle, CdkDropList,
    MatButtonModule, MatCheckboxModule, MatFormFieldModule, MatInputModule, MatSlideToggleModule,
    RouterLink,
  ],
  templateUrl: './variant-wizard-page.component.html',
  styleUrl: './variant-wizard-page.component.css',
})
export class VariantWizardPageComponent implements HasUnsavedChanges {
  readonly id = input.required<string>();

  private readonly api = inject(GelyanAPIService);
  private readonly router = inject(Router);
  private readonly snack = inject(MatSnackBar);
  private readonly confirmAction = inject(ConfirmActionService);
  private readonly document = inject(DOCUMENT);
  protected readonly scopeService = inject(AdminScopeService);

  protected readonly maxAxes = MAX_AXES;
  protected readonly maxVariants = MAX_VARIANTS;
  protected readonly displayModeLabel = swatchDisplayModeLabel;
  protected readonly visibilityOptions = Object.entries(PRODUCT_VISIBILITY_LABELS) as [ProductVisibilityDto, string][];

  protected readonly loading = signal(true);
  protected readonly submitting = signal(false);
  protected readonly error = signal('');
  protected readonly announcement = signal('');
  protected readonly dirty = signal(false);
  protected readonly step = signal<1 | 2 | 3 | 4>(1);

  private readonly loadedStore = signal<AdminScopeStoreDto | null>(null);
  private loadSequence = 0;

  protected readonly product = signal<AdminProductDetailDto | null>(null);
  protected readonly allAttributes = signal<readonly AdminAttributeDefinitionDto[]>([]);
  protected readonly attributeSet = signal<AdminAttributeSetDto | null>(null);

  // Step 1: selected axis attribute IDs in display order
  protected readonly selectedAxisIds = signal<string[]>([]);
  // Step 2: selected option codes per attribute ID
  protected readonly selectedOptionsByAttr = signal<Readonly<Record<string, string[]>>>({});
  // Step 2: inline "+ Nouvelle option" drafts keyed by attribute ID
  protected readonly inlineOptionDrafts = signal<Readonly<Record<string, InlineOptionDraft>>>({});

  // Step 3: bulk rules (maps keyed by `${axisId}:${optionCode}` to prevent stale cross-axis codes)
  protected readonly imageMode = signal<'none' | 'single' | 'by_attribute'>('none');
  protected readonly imageSingleMediaId = signal('');
  protected readonly imageAxisId = signal('');
  protected readonly imageByOption = signal<Readonly<Record<string, string>>>({});

  protected readonly priceMode = signal<'none' | 'single' | 'by_attribute'>('single');
  protected readonly priceSingle = signal('');
  protected readonly priceAxisId = signal('');
  protected readonly priceByOption = signal<Readonly<Record<string, string>>>({});

  protected readonly stockMode = signal<'none' | 'single' | 'by_attribute'>('single');
  protected readonly stockSingle = signal('10');
  protected readonly stockManage = signal(true);
  protected readonly stockAllowBackorder = signal(false);
  protected readonly stockLowThreshold = signal('');
  protected readonly stockAxisId = signal('');
  protected readonly stockByOption = signal<Readonly<Record<string, string>>>({});

  protected readonly variantProductType = signal<VariantProductTypeDto>('simple');
  protected readonly weightMode = signal<'none' | 'single' | 'by_attribute'>('single');
  protected readonly weightSingle = signal('');
  protected readonly weightAxisId = signal('');
  protected readonly weightByOption = signal<Readonly<Record<string, string>>>({});

  protected readonly defaultStatus = signal<GeneratedVariantStatusDto>('draft');
  protected readonly defaultVisibility = signal<ProductVisibilityDto>('not_visible');

  // Step 4: row overrides keyed by canonical combination key
  protected readonly rowEdits = signal<Readonly<Record<string, RowEdit>>>({});

  protected readonly channel = computed(() => {
    const store = this.loadedStore() ?? this.scopeService.workingStore();
    return this.scopeService.channels().find(({ id }) => id === store?.channel_id);
  });
  protected readonly currencyCode = computed(() => this.channel()?.base_currency ?? '');
  protected readonly parentName = computed(() => {
    const detail = this.product();
    const storeId = (this.loadedStore() ?? this.scopeService.workingStore())?.id;
    const tr = detail?.translations.find((t) => t.store_id === storeId) ?? detail?.translations[0];
    return tr?.name || detail?.sku || 'Produit configurable';
  });
  protected readonly existingVariantCount = computed(() => this.product()?.variants?.length ?? 0);
  protected readonly isAddMode = computed(() => this.existingVariantCount() > 0);
  protected readonly lockedAxisIds = computed(() => {
    if (!this.isAddMode()) return new Set<string>();
    return new Set((this.product()?.variant_axes ?? []).map((axis) => axis.attribute_id));
  });

  protected readonly eligibleAxes = computed(() => {
    const set = this.attributeSet();
    const memberIds = new Set((set?.items ?? []).map((item) => item.attribute_id));
    return this.allAttributes().filter(
      (attr) => memberIds.has(attr.id) && attr.data_type === 'select' && !attr.is_translatable && attr.is_variant_axis,
    );
  });

  protected readonly selectedAxes = computed(() => {
    const byId = new Map(this.eligibleAxes().map((attr) => [attr.id, attr]));
    return this.selectedAxisIds()
      .map((id) => byId.get(id))
      .filter((attr): attr is AdminAttributeDefinitionDto => !!attr);
  });

  private readonly existingCombinationMap = computed(() => {
    const axes = this.selectedAxes();
    const map = new Map<string, string>();
    for (const variant of this.product()?.variants ?? []) {
      const key = combinationKey(variant.option_values, axes);
      map.set(key, variant.sku);
    }
    return map;
  });

  protected readonly previewRows = computed<readonly PreviewRow[]>(() => {
    const detail = this.product();
    const axes = this.selectedAxes();
    if (!detail || !axes.length) return [];
    const optionLists = axes.map((axis) => {
      const chosen = new Set(this.selectedOptionsByAttr()[axis.id] ?? []);
      return axis.options.filter((opt) => chosen.has(opt.code));
    });
    if (optionLists.some((list) => !list.length)) return [];

    const existingMap = this.existingCombinationMap();
    const combos = cartesian(optionLists);
    const parentName = this.parentName();

    return combos.map((tuple) => {
      const combination: Record<string, string> = {};
      const skuParts = [detail.sku];
      const labelParts: string[] = [];
      tuple.forEach((opt, idx) => {
        const axis = axes[idx];
        combination[axis.code] = opt.code;
        skuParts.push(sanitizeSkuSegment(opt.code));
        labelParts.push(frenchCatalogLabel(opt.label_i18n, opt.code));
      });
      const key = combinationKey(combination, axes);
      const existingSku = existingMap.get(key) ?? null;
      return {
        key,
        combination,
        existing: existingSku !== null,
        existingSku,
        defaultSku: skuParts.join('-').slice(0, 64),
        defaultName: `${parentName} — ${labelParts.join(' / ')}`,
        defaultPrice: this.resolveDefaultPrice(axes, tuple),
        defaultStock: this.resolveDefaultStock(axes, tuple),
      };
    });
  });

  protected readonly newPreviewRows = computed(() => this.previewRows().filter((row) => !row.existing));
  protected readonly existingPreviewRows = computed(() => this.previewRows().filter((row) => row.existing));
  protected readonly toCreateRows = computed(() =>
    this.newPreviewRows().filter((row) => !this.rowEdits()[row.key]?.skip),
  );
  protected readonly totalCombinations = computed(() => this.previewRows().length);
  /** Backend enforces the 200-variant cap on the total Cartesian product (existing + skipped included). */
  protected readonly overVariantLimit = computed(() => this.totalCombinations() > MAX_VARIANTS);

  protected readonly canAdvanceStep1 = computed(() =>
    this.selectedAxes().length >= 1 && this.selectedAxes().length <= MAX_AXES,
  );
  protected readonly canAdvanceStep2 = computed(() =>
    this.selectedAxes().length >= 1
      && this.selectedAxes().every((axis) => (this.selectedOptionsByAttr()[axis.id]?.length ?? 0) > 0),
  );

  protected readonly step3Errors = computed<readonly string[]>(() => {
    const errors: string[] = [];
    const active = this.defaultStatus() === 'active';

    // Price validation
    if (this.priceMode() === 'single') {
      const raw = this.priceSingle().trim();
      if (raw && !parsePositiveDecimal(raw)) {
        errors.push('Saisissez un prix TTC valide supérieur à 0 (ex. 79,90).');
      } else if (active && !raw) {
        errors.push('Pour publier les variantes directement « En ligne », renseignez un prix TTC.');
      }
    } else if (this.priceMode() === 'by_attribute') {
      const axis = this.selectedAxes().find((a) => a.id === this.priceAxisId());
      if (axis) {
        for (const opt of this.selectedOptionsForAxis(axis)) {
          const raw = (this.priceByOption()[ruleOptionKey(axis.id, opt.code)] ?? '').trim();
          if (raw && !parsePositiveDecimal(raw)) {
            errors.push(`Prix invalide pour « ${this.optLabel(opt)} » (ex. 79,90).`);
          } else if (active && !raw) {
            errors.push(`Renseignez un prix TTC pour « ${this.optLabel(opt)} » ou choisissez le statut « Brouillon ».`);
          }
        }
      }
    } else if (active) {
      errors.push('Pour créer des variantes directement « En ligne », choisissez une règle de prix (ou passez en « Brouillon »).');
    }

    // Stock validation
    if (this.stockMode() === 'single') {
      const raw = this.stockSingle().trim();
      if (raw && !parseNonNegativeDecimal(raw)) {
        errors.push('Saisissez une quantité de stock valide (nombre positif ou nul).');
      }
    } else if (this.stockMode() === 'by_attribute') {
      const axis = this.selectedAxes().find((a) => a.id === this.stockAxisId());
      if (axis) {
        for (const opt of this.selectedOptionsForAxis(axis)) {
          const raw = (this.stockByOption()[ruleOptionKey(axis.id, opt.code)] ?? '').trim();
          if (raw && !parseNonNegativeDecimal(raw)) {
            errors.push(`Quantité de stock invalide pour « ${this.optLabel(opt)} ».`);
          }
        }
      }
    }
    const low = this.stockLowThreshold().trim();
    if (this.stockMode() !== 'none' && low && !parseNonNegativeDecimal(low)) {
      errors.push("Le seuil d'alerte stock bas doit être un nombre positif ou nul.");
    }

    // Weight validation (simple variants only)
    if (this.variantProductType() === 'simple') {
      if (this.weightMode() === 'single') {
        const raw = this.weightSingle().trim();
        if (raw && !parsePositiveInt(raw)) {
          errors.push("Saisissez un poids entier en grammes supérieur à 0 (ex. 600).");
        } else if (active && !raw) {
          errors.push("Pour publier des variantes simples directement « En ligne », renseignez un poids en grammes.");
        }
      } else if (this.weightMode() === 'by_attribute') {
        const axis = this.selectedAxes().find((a) => a.id === this.weightAxisId());
        if (axis) {
          for (const opt of this.selectedOptionsForAxis(axis)) {
            const raw = (this.weightByOption()[ruleOptionKey(axis.id, opt.code)] ?? '').trim();
            if (raw && !parsePositiveInt(raw)) {
              errors.push(`Poids invalide pour « ${this.optLabel(opt)} » (entier en grammes supérieur à 0).`);
            } else if (active && !raw) {
              errors.push(`Renseignez un poids en grammes pour « ${this.optLabel(opt)} » ou choisissez « Brouillon ».`);
            }
          }
        }
      } else if (active) {
        errors.push("Pour créer des variantes simples directement « En ligne », renseignez un poids (ou passez en « Brouillon »).");
      }
    }

    return errors;
  });

  protected readonly step4Errors = computed<readonly string[]>(() => {
    const errors: string[] = [];
    for (const row of this.toCreateRows()) {
      const sku = this.rowValue(row, 'sku').trim();
      if (!sku) {
        errors.push(`Le SKU est obligatoire pour ${row.defaultName}.`);
      }
      const price = this.rowValue(row, 'price').trim();
      if (price && !parsePositiveDecimal(price)) {
        errors.push(`Prix invalide pour ${sku || row.defaultSku} (ex. 79,90).`);
      }
      const stock = this.rowValue(row, 'stock').trim();
      if (stock && !parseNonNegativeDecimal(stock)) {
        errors.push(`Stock invalide pour ${sku || row.defaultSku}.`);
      }
    }
    return errors;
  });

  constructor() {
    effect(() => {
      const id = this.id();
      const store = this.scopeService.workingStore();
      if (id && store) {
        untracked(() => void this.openStore(id, store));
      }
    });
  }

  unsavedChangesCount(): number {
    return this.dirty() ? 1 : 0;
  }

  protected mediaRoleLabel(role: string): string {
    return MEDIA_ROLE_LABELS[role] ?? 'Image';
  }

  protected attrLabel(attr: AdminAttributeDefinitionDto): string {
    return frenchCatalogLabel(attr.label_i18n, attr.code);
  }

  protected optLabel(opt: AdminAttributeOptionDto): string {
    return frenchCatalogLabel(opt.label_i18n, opt.code);
  }

  protected optionColor(opt: AdminAttributeOptionDto): string | null {
    return opt.swatch_type === 'color' && /^#[\da-f]{6}$/i.test(opt.swatch_value ?? '')
      ? opt.swatch_value ?? null
      : null;
  }

  protected optionByCode(attr: AdminAttributeDefinitionDto, code: string): AdminAttributeOptionDto | undefined {
    return attr.options.find((o) => o.code === code);
  }

  protected selectedOptionsForAxis(attr: AdminAttributeDefinitionDto): AdminAttributeOptionDto[] {
    const chosen = new Set(this.selectedOptionsByAttr()[attr.id] ?? []);
    return attr.options.filter((opt) => chosen.has(opt.code));
  }

  protected isAxisSelected(attrId: string): boolean {
    return this.selectedAxisIds().includes(attrId);
  }

  protected axisPosition(attrId: string): number {
    return this.selectedAxisIds().indexOf(attrId);
  }

  protected isAxisDisabledInStep1(attrId: string): boolean {
    if (this.isAddMode()) return true;
    return !this.isAxisSelected(attrId) && this.selectedAxes().length >= MAX_AXES;
  }

  protected toggleAxis(attrId: string, checked: boolean): void {
    if (this.isAddMode() || this.lockedAxisIds().has(attrId)) return;
    this.dirty.set(true);
    if (checked) {
      if (this.selectedAxisIds().length >= MAX_AXES || this.selectedAxisIds().includes(attrId)) return;
      this.selectedAxisIds.update((list) => [...list, attrId]);
    } else {
      this.selectedAxisIds.update((list) => list.filter((id) => id !== attrId));
    }
    this.syncRuleAxes();
  }

  protected dropSelectedAxis(event: CdkDragDrop<AdminAttributeDefinitionDto[]>): void {
    this.moveSelectedAxis(event.previousIndex, event.currentIndex);
  }

  protected moveSelectedAxis(from: number, to: number): void {
    if (this.isAddMode()) return;
    const ids = [...this.selectedAxisIds()];
    if (from === to || to < 0 || to >= ids.length) return;
    moveItemInArray(ids, from, to);
    this.selectedAxisIds.set(ids);
    this.dirty.set(true);
    const moved = this.eligibleAxes().find((a) => a.id === ids[to]);
    if (moved) {
      this.announcement.set(`Axe « ${this.attrLabel(moved)} » déplacé en position ${to + 1} sur ${ids.length}.`);
    }
  }

  protected isOptionSelected(attrId: string, optionCode: string): boolean {
    return (this.selectedOptionsByAttr()[attrId] ?? []).includes(optionCode);
  }

  protected toggleOption(attrId: string, optionCode: string, checked: boolean): void {
    this.dirty.set(true);
    this.selectedOptionsByAttr.update((current) => {
      const existing = current[attrId] ?? [];
      const next = checked
        ? existing.includes(optionCode) ? existing : [...existing, optionCode]
        : existing.filter((c) => c !== optionCode);
      return { ...current, [attrId]: next };
    });
  }

  protected openInlineOption(attr: AdminAttributeDefinitionDto): void {
    const defaultType: OptionSwatchTypeDto = attr.display_mode === 'visual_swatch' ? 'color' : 'text';
    this.inlineOptionDrafts.update((current) => ({
      ...current,
      [attr.id]: {
        label: '',
        code: '',
        codeEdited: false,
        swatchType: defaultType,
        swatchHex: '#1f2a44',
        swatchText: '',
        imageFile: null,
        saving: false,
        error: '',
      },
    }));
  }

  protected closeInlineOption(attrId: string): void {
    this.inlineOptionDrafts.update((current) => {
      const next = { ...current };
      delete next[attrId];
      return next;
    });
  }

  protected updateInlineOption(attrId: string, patch: Partial<InlineOptionDraft>): void {
    this.inlineOptionDrafts.update((current) => {
      const existing = current[attrId];
      if (!existing) return current;
      const updated = { ...existing, ...patch };
      if (patch.label !== undefined && !updated.codeEdited) {
        updated.code = optionCatalogCode(patch.label);
      }
      return { ...current, [attrId]: updated };
    });
  }

  protected onInlineOptionFile(attrId: string, event: Event): void {
    const input = event.target as HTMLInputElement;
    const file = input.files?.[0] ?? null;
    input.value = '';
    if (file) {
      this.updateInlineOption(attrId, { swatchType: 'image', imageFile: file });
    }
  }

  protected clearInlineOptionFile(attrId: string): void {
    this.updateInlineOption(attrId, { imageFile: null });
  }

  protected async createInlineOption(attr: AdminAttributeDefinitionDto, event: Event): Promise<void> {
    event.preventDefault();
    const draft = this.inlineOptionDrafts()[attr.id];
    if (!draft || draft.saving) return;
    const label = draft.label.trim();
    if (!label) {
      this.updateInlineOption(attr.id, { error: 'Renseignez le libellé de la nouvelle option.' });
      return;
    }
    const code = (draft.code.trim() || optionCatalogCode(label)).toLowerCase();
    if (!code) {
      this.updateInlineOption(attr.id, { error: 'Renseignez un code technique valide (lettres ou chiffres).' });
      return;
    }
    this.updateInlineOption(attr.id, { saving: true, error: '' });
    try {
      const swatchType: OptionSwatchTypeDto = draft.swatchType === 'image' ? 'text' : draft.swatchType;
      const swatchValue = swatchType === 'color'
        ? draft.swatchHex.toLowerCase()
        : (draft.swatchText.trim().slice(0, 16) || null);
      let created = await firstValueFrom(
        this.api.createAdminAttributeOption(attr.id, {
          code,
          label_i18n: { fr: label, 'fr-FR': label },
          swatch_type: swatchType,
          swatch_value: swatchValue,
          sort_order: attr.options.length * 10,
        }),
      );
      let imageFailed = false;
      if (draft.swatchType === 'image' && draft.imageFile) {
        try {
          created = await firstValueFrom(
            this.api.uploadAdminAttributeOptionSwatchImage(attr.id, created.id, { file: draft.imageFile }),
          );
        } catch {
          imageFailed = true;
        }
      }
      this.allAttributes.update((list) => list.map((item) =>
        item.id === attr.id ? { ...item, options: [...item.options, created] } : item,
      ));
      this.toggleOption(attr.id, created.code, true);
      this.closeInlineOption(attr.id);
      this.snack.open(
        imageFailed
          ? `Option « ${label} » créée et cochée ; l'image n'a pas pu être envoyée.`
          : `Option « ${label} » créée et sélectionnée.`,
        undefined,
        { duration: 4500 },
      );
    } catch (err) {
      this.updateInlineOption(attr.id, {
        saving: false,
        error: translateAdminApiError(err, "Impossible de créer cette option."),
      });
    }
  }

  protected setVariantProductType(type: VariantProductTypeDto): void {
    this.variantProductType.set(type);
    this.stockManage.set(type === 'simple');
    this.dirty.set(true);
  }

  protected imageByOptionValue(axisId: string, optionCode: string): string {
    return this.imageByOption()[ruleOptionKey(axisId, optionCode)] ?? '';
  }

  protected setImageByOption(axisId: string, optionCode: string, mediaId: string): void {
    this.dirty.set(true);
    this.imageByOption.update((map) => ({ ...map, [ruleOptionKey(axisId, optionCode)]: mediaId }));
  }

  protected priceByOptionValue(axisId: string, optionCode: string): string {
    return this.priceByOption()[ruleOptionKey(axisId, optionCode)] ?? '';
  }

  protected setPriceByOption(axisId: string, optionCode: string, value: string): void {
    this.dirty.set(true);
    this.priceByOption.update((map) => ({ ...map, [ruleOptionKey(axisId, optionCode)]: value }));
  }

  protected stockByOptionValue(axisId: string, optionCode: string): string {
    return this.stockByOption()[ruleOptionKey(axisId, optionCode)] ?? '';
  }

  protected setStockByOption(axisId: string, optionCode: string, value: string): void {
    this.dirty.set(true);
    this.stockByOption.update((map) => ({ ...map, [ruleOptionKey(axisId, optionCode)]: value }));
  }

  protected weightByOptionValue(axisId: string, optionCode: string): string {
    return this.weightByOption()[ruleOptionKey(axisId, optionCode)] ?? '';
  }

  protected setWeightByOption(axisId: string, optionCode: string, value: string): void {
    this.dirty.set(true);
    this.weightByOption.update((map) => ({ ...map, [ruleOptionKey(axisId, optionCode)]: value }));
  }

  protected rowValue(row: PreviewRow, field: 'sku' | 'name' | 'price' | 'stock'): string {
    const edit = this.rowEdits()[row.key];
    if (edit && edit[field] !== undefined) return edit[field];
    switch (field) {
      case 'sku': return row.defaultSku;
      case 'name': return row.defaultName;
      case 'price': return row.defaultPrice;
      case 'stock': return row.defaultStock;
    }
  }

  protected isRowSkipped(row: PreviewRow): boolean {
    return !!this.rowEdits()[row.key]?.skip;
  }

  protected updateRowEdit(rowKey: string, patch: Partial<RowEdit>): void {
    this.dirty.set(true);
    this.rowEdits.update((current) => ({
      ...current,
      [rowKey]: { ...current[rowKey], ...patch },
    }));
  }

  protected goToStep(target: 1 | 2 | 3 | 4): void {
    this.error.set('');
    if (target >= 2 && !this.canAdvanceStep1()) return;
    if (target >= 3 && !this.canAdvanceStep2()) return;
    if (target === 4 && this.step3Errors().length > 0) return;
    if (target === 3) this.syncRuleAxes();
    this.step.set(target);
    this.document.defaultView?.requestAnimationFrame(() => {
      this.document.getElementById('wiz-step-heading')?.focus();
    });
  }

  protected imageRuleSummary(): string {
    if (this.imageMode() === 'none') return 'Aucune';
    if (this.imageMode() === 'single') return 'Une image pour toutes';
    const axis = this.selectedAxes().find((a) => a.id === this.imageAxisId());
    return axis ? `Par valeur de ${this.attrLabel(axis)}` : 'Par attribut';
  }

  protected priceRuleSummary(): string {
    if (this.priceMode() === 'none') return 'Aucun (brouillon)';
    if (this.priceMode() === 'single') {
      return this.priceSingle().trim()
        ? `${this.priceSingle().trim()} ${this.currencyCode()} TTC pour toutes`.trim()
        : 'Un prix pour toutes';
    }
    const axis = this.selectedAxes().find((a) => a.id === this.priceAxisId());
    return axis ? `Par ${this.attrLabel(axis)}` : 'Par attribut';
  }

  protected stockRuleSummary(): string {
    if (this.stockMode() === 'none') return 'Aucun';
    if (this.stockMode() === 'single') return `${this.stockSingle().trim() || '0'} unité(s) pour toutes`;
    const axis = this.selectedAxes().find((a) => a.id === this.stockAxisId());
    return axis ? `Par ${this.attrLabel(axis)}` : 'Par attribut';
  }

  protected weightRuleSummary(): string {
    if (this.variantProductType() === 'virtual') return 'Produit virtuel · sans poids';
    if (this.weightMode() === 'single' && this.weightSingle().trim()) {
      return `Produit simple · ${this.weightSingle().trim()} g`;
    }
    if (this.weightMode() === 'by_attribute') return 'Produit simple · poids par attribut';
    return 'Produit simple';
  }

  protected async submitGeneration(): Promise<void> {
    const detail = this.product();
    if (
      !detail
      || this.submitting()
      || this.overVariantLimit()
      || !this.toCreateRows().length
      || this.step3Errors().length > 0
      || this.step4Errors().length > 0
    ) {
      return;
    }
    this.submitting.set(true);
    this.error.set('');
    try {
      const payload = this.buildGeneratePayload();
      const result = await firstValueFrom(this.api.generateAdminProductVariants(detail.id, payload));
      this.dirty.set(false);
      const created = result.created_variants.length;
      const skipped = result.skipped_existing_count;
      const msg = skipped > 0
        ? `${created} variante(s) créée(s) (${skipped} combinaison(s) déjà existante(s) ignorée(s)).`
        : `${created} variante(s) créée(s).`;
      this.snack.open(msg, undefined, { duration: 5000 });
      await this.router.navigate(['/products', detail.id], { fragment: 'variants' });
    } catch (err) {
      const code = adminProblemCode(err);
      if (code === 'variant_combination_conflict') {
        const store = this.loadedStore() ?? this.scopeService.workingStore();
        if (store) {
          try {
            const fresh = await firstValueFrom(this.api.getAdminProduct(detail.id, { store_id: store.id }));
            this.product.set(fresh);
          } catch {
            // Keep existing preview if refresh fails
          }
        }
        this.error.set(
          "Une autre opération vient de créer certaines combinaisons ; l'aperçu a été actualisé, relancez la génération.",
        );
      } else {
        this.error.set(
          translateAdminApiError(err, 'Impossible de générer les variantes. Vérifiez les champs et réessayez.'),
        );
      }
      this.submitting.set(false);
    }
  }

  private buildGeneratePayload(): GenerateVariantsRequestDto {
    const axes = this.selectedAxes();
    const axesInput = axes.map((axis, position) => ({
      attribute_id: axis.id,
      position,
      option_codes: this.selectedOptionsByAttr()[axis.id] ?? [],
    }));

    const currency = this.currencyCode() || 'EUR';
    let price_rule: VariantPriceRuleDto = { mode: 'none' };
    if (this.priceMode() === 'single') {
      const price = parsePositiveDecimal(this.priceSingle());
      if (price) price_rule = { mode: 'single', price, currency_code: currency, tax_included: true };
    } else if (this.priceMode() === 'by_attribute') {
      const axis = axes.find((a) => a.id === this.priceAxisId());
      if (axis) {
        const values: Record<string, string> = {};
        for (const opt of this.selectedOptionsForAxis(axis)) {
          const parsed = parsePositiveDecimal(this.priceByOptionValue(axis.id, opt.code));
          if (parsed) values[opt.code] = parsed;
        }
        if (Object.keys(values).length) {
          price_rule = { mode: 'by_attribute', attribute_id: axis.id, currency_code: currency, tax_included: true, values };
        }
      }
    }

    let stock_rule: VariantStockRuleDto = { mode: 'none' };
    const lowThreshold = parseNonNegativeDecimal(this.stockLowThreshold());
    if (this.stockMode() === 'single') {
      const qty = parseNonNegativeDecimal(this.stockSingle()) ?? '0';
      stock_rule = {
        mode: 'single',
        quantity: qty,
        manage_stock: this.stockManage(),
        allow_backorder: this.stockAllowBackorder(),
        low_stock_threshold: lowThreshold,
      };
    } else if (this.stockMode() === 'by_attribute') {
      const axis = axes.find((a) => a.id === this.stockAxisId());
      if (axis) {
        const values: Record<string, string> = {};
        for (const opt of this.selectedOptionsForAxis(axis)) {
          const parsed = parseNonNegativeDecimal(this.stockByOptionValue(axis.id, opt.code));
          if (parsed) values[opt.code] = parsed;
        }
        if (Object.keys(values).length) {
          stock_rule = {
            mode: 'by_attribute',
            attribute_id: axis.id,
            manage_stock: this.stockManage(),
            allow_backorder: this.stockAllowBackorder(),
            low_stock_threshold: lowThreshold,
            values,
          };
        }
      }
    }

    let weight_rule: VariantWeightRuleDto = { mode: 'none' };
    if (this.variantProductType() === 'simple') {
      if (this.weightMode() === 'single') {
        const grams = parsePositiveInt(this.weightSingle());
        if (grams) weight_rule = { mode: 'single', weight_grams: grams };
      } else if (this.weightMode() === 'by_attribute') {
        const axis = axes.find((a) => a.id === this.weightAxisId());
        if (axis) {
          const values: Record<string, number> = {};
          for (const opt of this.selectedOptionsForAxis(axis)) {
            const grams = parsePositiveInt(this.weightByOptionValue(axis.id, opt.code));
            if (grams) values[opt.code] = grams;
          }
          if (Object.keys(values).length) {
            weight_rule = { mode: 'by_attribute', attribute_id: axis.id, values };
          }
        }
      }
    }

    let image_rule: VariantImageRuleDto = { mode: 'none' };
    if (this.imageMode() === 'single' && this.imageSingleMediaId()) {
      image_rule = { mode: 'single', source_media_id: this.imageSingleMediaId() };
    } else if (this.imageMode() === 'by_attribute') {
      const axis = axes.find((a) => a.id === this.imageAxisId());
      if (axis) {
        const values: Record<string, string> = {};
        for (const opt of this.selectedOptionsForAxis(axis)) {
          const mediaId = this.imageByOptionValue(axis.id, opt.code);
          if (mediaId) values[opt.code] = mediaId;
        }
        if (Object.keys(values).length) {
          image_rule = { mode: 'by_attribute', attribute_id: axis.id, values };
        }
      }
    }

    const overrides: VariantGenerationOverrideDto[] = [];
    for (const row of this.newPreviewRows()) {
      const edit = this.rowEdits()[row.key];
      if (!edit) continue;
      const override: VariantGenerationOverrideDto = { combination: { ...row.combination } };
      let hasChange = false;
      if (edit.skip) {
        override.skip = true;
        hasChange = true;
      } else {
        if (edit.sku !== undefined && edit.sku.trim() && edit.sku.trim() !== row.defaultSku) {
          override.sku = edit.sku.trim();
          hasChange = true;
        }
        if (edit.name !== undefined && edit.name.trim() && edit.name.trim() !== row.defaultName) {
          override.name = edit.name.trim();
          hasChange = true;
        }
        if (edit.price !== undefined && edit.price.trim() !== row.defaultPrice) {
          const parsed = parsePositiveDecimal(edit.price);
          if (parsed) {
            override.price = parsed;
            hasChange = true;
          }
        }
        if (edit.stock !== undefined && edit.stock.trim() !== row.defaultStock) {
          const parsed = parseNonNegativeDecimal(edit.stock);
          if (parsed) {
            override.quantity = parsed;
            hasChange = true;
          }
        }
      }
      if (hasChange) overrides.push(override);
    }

    return {
      axes: axesInput,
      variant_product_type: this.variantProductType(),
      default_status: this.defaultStatus(),
      default_visibility: this.defaultVisibility(),
      price_rule,
      stock_rule,
      weight_rule,
      image_rule,
      overrides,
    };
  }

  private resolveDefaultPrice(axes: readonly AdminAttributeDefinitionDto[], tuple: readonly AdminAttributeOptionDto[]): string {
    if (this.priceMode() === 'single') return this.priceSingle().trim();
    if (this.priceMode() === 'by_attribute') {
      const idx = axes.findIndex((a) => a.id === this.priceAxisId());
      if (idx >= 0) return this.priceByOptionValue(axes[idx].id, tuple[idx].code).trim();
    }
    return '';
  }

  private resolveDefaultStock(axes: readonly AdminAttributeDefinitionDto[], tuple: readonly AdminAttributeOptionDto[]): string {
    if (this.stockMode() === 'single') return this.stockSingle().trim();
    if (this.stockMode() === 'by_attribute') {
      const idx = axes.findIndex((a) => a.id === this.stockAxisId());
      if (idx >= 0) return this.stockByOptionValue(axes[idx].id, tuple[idx].code).trim();
    }
    return '';
  }

  private syncRuleAxes(): void {
    const firstId = this.selectedAxisIds()[0] ?? '';
    if (!this.selectedAxisIds().includes(this.imageAxisId())) this.imageAxisId.set(firstId);
    if (!this.selectedAxisIds().includes(this.priceAxisId())) this.priceAxisId.set(firstId);
    if (!this.selectedAxisIds().includes(this.stockAxisId())) this.stockAxisId.set(firstId);
    if (!this.selectedAxisIds().includes(this.weightAxisId())) this.weightAxisId.set(firstId);
  }

  private resetWizardState(): void {
    this.step.set(1);
    this.inlineOptionDrafts.set({});
    this.imageMode.set('none');
    this.imageSingleMediaId.set('');
    this.imageByOption.set({});
    this.priceMode.set('single');
    this.priceSingle.set('');
    this.priceByOption.set({});
    this.stockMode.set('single');
    this.stockSingle.set('10');
    this.stockManage.set(true);
    this.stockAllowBackorder.set(false);
    this.stockLowThreshold.set('');
    this.stockByOption.set({});
    this.variantProductType.set('simple');
    this.weightMode.set('single');
    this.weightSingle.set('');
    this.weightByOption.set({});
    this.defaultStatus.set('draft');
    this.defaultVisibility.set('not_visible');
    this.rowEdits.set({});
    this.dirty.set(false);
  }

  private async openStore(productId: string, store: AdminScopeStoreDto): Promise<void> {
    const previous = this.loadedStore();
    if (previous && previous.id !== store.id && this.dirty()) {
      const confirmed = await this.confirmAction.confirm({
        title: 'Changer de boutique sans enregistrer ?',
        message: "Votre saisie en cours dans l'assistant sera perdue.",
        confirmLabel: 'Changer de boutique',
        cancelLabel: "Rester dans l'assistant",
        destructive: true,
      });
      if (!confirmed) {
        if (store.id === this.scopeService.workingStore()?.id) {
          this.scopeService.selectWorkingStore(previous.id);
        }
        return;
      }
    }
    if (store.id !== this.scopeService.workingStore()?.id || productId !== this.id()) return;
    this.loadedStore.set(store);
    await this.load(productId, store.id);
  }

  private async load(productId: string, storeId: string): Promise<void> {
    const seq = ++this.loadSequence;
    this.loading.set(true);
    this.error.set('');
    this.resetWizardState();
    try {
      const [detail, attributesRes, setsRes] = await Promise.all([
        firstValueFrom(this.api.getAdminProduct(productId, { store_id: storeId })),
        firstValueFrom(this.api.listAdminAttributes()),
        firstValueFrom(this.api.listAdminAttributeSets()),
      ]);
      if (seq !== this.loadSequence || productId !== this.id() || storeId !== this.scopeService.workingStore()?.id) {
        return;
      }
      if (detail.product_type !== 'configurable') {
        await this.router.navigate(['/products', productId]);
        return;
      }
      this.product.set(detail);
      this.allAttributes.set(attributesRes.items);
      const set = setsRes.items.find((s) => s.id === detail.attribute_set_id) ?? null;
      this.attributeSet.set(set);

      const existingAxes = [...(detail.variant_axes ?? [])].sort((a, b) => a.position - b.position);
      if (existingAxes.length) {
        this.selectedAxisIds.set(existingAxes.map((axis) => axis.attribute_id));
      } else {
        const eligible = this.eligibleAxes();
        this.selectedAxisIds.set(eligible.slice(0, 2).map((attr) => attr.id));
      }

      // Pre-select option codes already used by existing variants
      const preselected: Record<string, string[]> = {};
      for (const axis of existingAxes) {
        const codes = new Set<string>();
        for (const variant of detail.variants ?? []) {
          const val = variant.option_values[axis.attribute_code];
          if (val) codes.add(val);
        }
        preselected[axis.attribute_id] = Array.from(codes);
      }
      this.selectedOptionsByAttr.set(preselected);
      this.syncRuleAxes();
      this.dirty.set(false);
    } catch (err) {
      if (seq === this.loadSequence) {
        this.error.set(translateAdminApiError(err, "Impossible de charger l'assistant de variantes."));
      }
    } finally {
      if (seq === this.loadSequence) this.loading.set(false);
    }
  }
}
