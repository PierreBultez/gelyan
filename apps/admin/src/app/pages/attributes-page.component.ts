import { InteractivityChecker } from '@angular/cdk/a11y';
import { CdkDrag, CdkDragHandle, CdkDropList, type CdkDragDrop, moveItemInArray } from '@angular/cdk/drag-drop';
import { Component, computed, DestroyRef, DOCUMENT, effect, inject, signal, untracked, viewChild, type ElementRef } from '@angular/core';
import { FormField, applyEach, form, disabled, max, maxLength, min, pattern, required } from '@angular/forms/signals';
import { MatButtonModule } from '@angular/material/button';
import { MatCheckboxModule } from '@angular/material/checkbox';
import { MatFormFieldModule } from '@angular/material/form-field';
import { MatInputModule } from '@angular/material/input';
import { MatSidenavModule } from '@angular/material/sidenav';
import { MatSlideToggleModule, type MatSlideToggleChange } from '@angular/material/slide-toggle';
import { MatSnackBar } from '@angular/material/snack-bar';
import { MatTableModule } from '@angular/material/table';
import { MatTabsModule } from '@angular/material/tabs';
import { RouterLink } from '@angular/router';
import {
  type AdminAttributeDefinitionDto, type AdminAttributeOptionDto, type AdminAttributeSetDto,
  type AdminAttributeSetItemInputDto, type OptionSwatchTypeDto, type SwatchDisplayModeDto,
  GelyanAPIService, listAdminAttributesResource, listAdminAttributeSetsResource,
} from '@gelyan/sdk-angular';
import { firstValueFrom, take } from 'rxjs';

import { AdminAuthService } from '../core/admin-auth.service';
import { attributeCatalogCode, OPTION_CODE_PATTERN, optionCatalogCode } from '../core/admin-catalog-code';
import { translateAdminApiError } from '../core/admin-error';
import {
  ATTRIBUTE_TYPE_LABELS,
  frenchCatalogLabel,
  SWATCH_DISPLAY_MODE_LABELS,
  swatchDisplayModeLabel,
} from '../core/admin-status-labels';
import { ConfirmActionService } from '../core/confirm-action.service';
import { AdminAlertComponent } from '../ui/admin-alert.component';
import { AdminIconComponent } from '../ui/admin-icon.component';
import { AdminStatusBadgeComponent } from '../ui/admin-status-badge.component';

type ToggleField = 'is_filterable' | 'is_searchable';
type EditorKind = 'attribute' | 'set';

export interface AttributeOptionDraft {
  id: string | null;
  code: string;
  label: string;
  swatchType: OptionSwatchTypeDto;
  swatchValue: string;
  swatchImageUrl: string | null;
  pendingFile: File | null;
  uploading: boolean;
}

const EMPTY_ATTRIBUTE = {
  label: '',
  code: '',
  dataType: 'select',
  displayMode: 'dropdown' as SwatchDisplayModeDto,
  isVariantAxis: false,
  updatePreviewImage: false,
  useProductImageForSwatch: false,
  showInProductList: false,
  filterable: true,
  searchFilterable: true,
  facetPosition: 100,
  searchable: true,
  required: false,
  translatable: false,
};
const EMPTY_SET = { name: '', code: '' };

/** Data types a storefront filter supports (`chk_attribute_definitions_filter_types`). */
export const FILTERABLE_DATA_TYPES: readonly string[] = ['select', 'multiselect', 'boolean'];
/** Storefront listing URL parameters: never an attribute filter code (spec §5). */
export const RESERVED_FILTER_CODES: readonly string[] = ['q', 'prix', 'tri', 'page', 'stock', 'categorie'];
/** Built-in facet codes of the listing API and campaign parameters (`utm_*` too). */
export const RESERVED_FACET_CODES: readonly string[] = ['price', 'category', 'in_stock'];
export const CAMPAIGN_CODES: readonly string[] = ['gclid', 'fbclid', 'msclkid', 'mc_cid', 'mc_eid'];

/** Why the attribute cannot be a storefront filter, in French (`null` when it can). */
export function filterBlocker(dataType: string, code: string): string | null {
  if (!FILTERABLE_DATA_TYPES.includes(dataType)) {
    return 'Seuls les attributs de type liste, liste multiple ou oui/non peuvent servir de filtre.';
  }
  if (RESERVED_FILTER_CODES.includes(code)) {
    return `Le code « ${code} » est réservé aux adresses de la boutique (${RESERVED_FILTER_CODES.join(', ')}) : choisissez un autre code pour en faire un filtre.`;
  }
  if (RESERVED_FACET_CODES.includes(code)) {
    return `Le code « ${code} » est réservé aux filtres intégrés de la boutique (prix, catégorie, disponibilité) : choisissez un autre code pour en faire un filtre.`;
  }
  if (code.startsWith('utm_') || CAMPAIGN_CODES.includes(code)) {
    return `Le code « ${code} » est réservé aux paramètres de campagne (utm_…, ${CAMPAIGN_CODES.join(', ')}) : choisissez un autre code pour en faire un filtre.`;
  }
  return null;
}
const EMPTY_OPTION = { code: '', label: '', swatchHex: '#111111', swatchText: '' };

const HEX_COLOR_RE = /^#(?:[0-9a-f]{3}|[0-9a-f]{6})$/i;
const FULL_HEX_RE = /^#[0-9a-f]{6}$/i;

function normalizeHex(raw: string): string | null {
  const trimmed = raw.trim().toLowerCase();
  if (!HEX_COLOR_RE.test(trimmed)) return null;
  if (trimmed.length === 4) {
    return `#${trimmed[1]}${trimmed[1]}${trimmed[2]}${trimmed[2]}${trimmed[3]}${trimmed[3]}`;
  }
  return trimmed;
}

@Component({
  selector: 'gelyan-admin-attributes-page',
  imports: [
    AdminAlertComponent, AdminIconComponent, AdminStatusBadgeComponent, CdkDrag, CdkDragHandle,
    CdkDropList, FormField, MatButtonModule, MatCheckboxModule, MatFormFieldModule, MatInputModule,
    MatSidenavModule, MatSlideToggleModule, MatTableModule, MatTabsModule, RouterLink,
  ],
  templateUrl: './attributes-page.component.html',
  styleUrl: './attributes-page.component.css',
})
export class AttributesPageComponent {
  private readonly auth = inject(AdminAuthService);
  private readonly api = inject(GelyanAPIService);
  private readonly confirm = inject(ConfirmActionService);
  private readonly snack = inject(MatSnackBar);
  private readonly document = inject(DOCUMENT);
  private readonly destroyRef = inject(DestroyRef);
  protected readonly canEditSchema = this.auth.canWriteCatalogSchema;
  private readonly interactivity = inject(InteractivityChecker);
  protected readonly attributesResource = listAdminAttributesResource();
  protected readonly setsResource = listAdminAttributeSetsResource();
  protected readonly attributes = computed(() =>
    this.attributesResource.hasValue() ? this.attributesResource.value().items : [],
  );
  protected readonly sets = computed(() =>
    this.setsResource.hasValue() ? this.setsResource.value().items : [],
  );
  protected readonly setsByAttribute = computed(() => {
    const counts = new Map<string, number>();
    for (const set of this.sets()) {
      for (const item of set.items) counts.set(item.attribute_id, (counts.get(item.attribute_id) ?? 0) + 1);
    }
    return counts;
  });
  protected readonly tab = signal(0);
  protected readonly editorKind = signal<EditorKind | null>(null);
  protected readonly selectedAttribute = signal<AdminAttributeDefinitionDto | null>(null);
  protected readonly selectedSet = signal<AdminAttributeSetDto | null>(null);
  protected readonly busy = signal(false);
  protected readonly error = signal('');
  protected readonly editorError = signal('');
  protected readonly announcement = signal('');
  protected readonly options = signal<AttributeOptionDraft[]>([]);
  protected readonly anyOptionUploading = computed(() => this.options().some((o) => o.uploading));
  protected readonly optionsForm = form(this.options, (path) => applyEach(path, (option) => {
    disabled(option.label, () => !this.canEditSchema() || this.busy() || this.anyOptionUploading());
    disabled(option.swatchValue, () => !this.canEditSchema() || this.busy() || this.anyOptionUploading());
    maxLength(option.swatchValue, 64);
  }));
  protected readonly members = signal<{ id: string; chosen: boolean }[]>([]);
  protected readonly membersForm = form(this.members, (path) => applyEach(path, (member) => {
    disabled(member.chosen, () => !this.canEditSchema() || this.busy());
  }));
  private readonly toggles = signal(new Map<string, boolean>());
  private readonly versions = new Map<string, number>();
  private readonly editorHeading = viewChild<ElementRef<HTMLElement>>('editorHeading');
  private opener: HTMLElement | null = null;
  private codeEdited = false;

  protected readonly attrModel = signal(EMPTY_ATTRIBUTE);
  protected readonly setModel = signal(EMPTY_SET);
  protected readonly optionModel = signal(EMPTY_OPTION);
  protected readonly attrForm = form(this.attrModel, (path) => {
    required(path.label);
    required(path.code);
    pattern(path.code, /^[a-z][a-z0-9_]{0,63}$/);
    disabled(path.code, () => !!this.selectedAttribute() || !this.canEditSchema());
    disabled(path.dataType, () => !!this.selectedAttribute() || !this.canEditSchema());
    disabled(path.label, () => !this.canEditSchema());
    for (const setting of [
      path.searchable, path.required,
      path.updatePreviewImage, path.useProductImageForSwatch, path.showInProductList,
    ]) {
      disabled(setting, () => !this.canEditSchema());
    }
    // Filters: select, multi-select and yes/no attributes only (the hint explains why).
    const notFilterable = () => !this.canEditSchema() || !FILTERABLE_DATA_TYPES.includes(this.attrModel().dataType);
    disabled(path.filterable, notFilterable);
    disabled(path.searchFilterable, notFilterable);
    disabled(path.facetPosition, notFilterable);
    required(path.facetPosition);
    min(path.facetPosition, 0);
    max(path.facetPosition, 10000);
    disabled(path.isVariantAxis, () => !this.canEditSchema() || this.attrModel().dataType !== 'select' || this.attrModel().translatable);
    disabled(path.translatable, () => !this.canEditSchema() || !!this.selectedAttribute() || this.attrModel().isVariantAxis);
  });
  protected readonly setForm = form(this.setModel, (path) => {
    required(path.name);
    required(path.code);
    pattern(path.code, /^[a-z][a-z0-9_]{0,63}$/);
    disabled(path.code, () => !!this.selectedSet() || !this.canEditSchema());
    disabled(path.name, () => !this.canEditSchema());
  });
  protected readonly optionForm = form(this.optionModel, (path) => {
    pattern(path.code, OPTION_CODE_PATTERN);
    maxLength(path.swatchText, 16);
  });

  constructor() {
    this.destroyRef.onDestroy(() => this.revokePendingObjectUrls());
    // A new attribute's search-page filter follows the category filter until set by hand (spec §2).
    effect(() => {
      const filterable = this.attrModel().filterable;
      untracked(() => {
        if (!this.selectedAttribute() && !this.attrForm.searchFilterable().dirty()
          && this.attrModel().searchFilterable !== filterable) {
          this.attrModel.update((model) => ({ ...model, searchFilterable: filterable }));
        }
      });
    });
  }

  protected typeLabel(type: string): string {
    return ATTRIBUTE_TYPE_LABELS[type] ?? 'Autre';
  }

  protected readonly displayModeLabel = swatchDisplayModeLabel;
  protected readonly displayModes = Object.entries(SWATCH_DISPLAY_MODE_LABELS) as [SwatchDisplayModeDto, string][];
  protected readonly typeOptions = Object.entries(ATTRIBUTE_TYPE_LABELS).filter(([id]) => id !== 'textarea');
  protected readonly label = frenchCatalogLabel;
  protected readonly columns = ['attribute', 'type', 'values', 'axis', 'filter', 'search', 'products'];
  protected readonly isSelectType = computed(() => this.attrModel().dataType === 'select');
  protected readonly filterableType = computed(() => FILTERABLE_DATA_TYPES.includes(this.attrModel().dataType));
  /** Accessible error shown under the filter settings while a filter is on for a reserved code. */
  protected readonly filterError = computed(() => {
    const draft = this.attrModel();
    if (!this.filterableType() || !(draft.filterable || draft.searchFilterable)) return null;
    return filterBlocker(draft.dataType, draft.code.trim());
  });
  /** Quick toggle of the list: off for other types and for reserved codes (`filterBlocker`). */
  protected readonly canBeFilter = (dataType: string, code: string) => filterBlocker(dataType, code) === null;
  protected readonly supportsOptions = computed(() => ['select', 'multiselect'].includes(this.attrModel().dataType));

  protected newItem(event: Event): void {
    if (!this.canEditSchema()) return;
    if (this.tab() === 0) this.openAttribute(null, event);
    else this.openSet(null, event);
  }

  protected openAttribute(attribute: AdminAttributeDefinitionDto | null, event: Event): void {
    if (this.busy() || (!attribute && !this.canEditSchema())) return;
    this.opener = (event.target as HTMLElement)?.closest('button') ?? (this.document.activeElement as HTMLElement | null);
    this.editorError.set('');
    this.codeEdited = false;
    this.selectedAttribute.set(attribute);
    this.attrForm().reset(attribute ? {
      label: this.label(attribute.label_i18n, attribute.code),
      code: attribute.code,
      dataType: attribute.data_type,
      displayMode: attribute.display_mode ?? 'dropdown',
      isVariantAxis: !!attribute.is_variant_axis,
      updatePreviewImage: !!attribute.update_preview_image,
      useProductImageForSwatch: !!attribute.use_product_image_for_swatch,
      showInProductList: !!attribute.show_in_product_list,
      filterable: this.toggleValue(attribute, 'is_filterable'),
      searchFilterable: !!attribute.is_filterable_in_search,
      facetPosition: attribute.facet_position ?? 100,
      searchable: this.toggleValue(attribute, 'is_searchable'),
      required: !!attribute.is_required,
      translatable: !!attribute.is_translatable,
    } : EMPTY_ATTRIBUTE);
    this.options.set((attribute?.options ?? []).map((option) => ({
      id: option.id,
      code: option.code,
      label: this.label(option.label_i18n, option.code),
      swatchType: option.swatch_type,
      swatchValue: option.swatch_value ?? (option.swatch_type === 'color' ? '#111111' : ''),
      swatchImageUrl: option.swatch_image_url ?? null,
      pendingFile: null,
      uploading: false,
    })));
    this.optionForm().reset(EMPTY_OPTION);
    this.editorKind.set('attribute');
    this.focusEditor();
  }

  protected openSet(set: AdminAttributeSetDto | null, event: Event): void {
    if (this.busy() || (!set && !this.canEditSchema())) return;
    this.opener = (event.target as HTMLElement)?.closest('button') ?? (this.document.activeElement as HTMLElement | null);
    this.editorError.set('');
    this.codeEdited = false;
    this.selectedSet.set(set);
    this.setForm().reset(set ? { name: set.name, code: set.code } : EMPTY_SET);
    const selected = new Set(set?.items.map(({ attribute_id }) => attribute_id));
    const ids = [...new Set([...selected, ...this.attributes().map((attribute) => attribute.id)])];
    this.membersForm().reset(ids.map((id) => ({ id, chosen: selected.has(id) })));
    this.editorKind.set('set');
    this.focusEditor();
  }

  protected closeEditor(): void {
    if (this.busy() || this.anyOptionUploading() || !this.editorKind()) return;
    this.revokePendingObjectUrls();
    this.editorKind.set(null);
    const target = this.opener;
    this.document.defaultView?.requestAnimationFrame(() => target?.focus());
  }

  private revokePendingObjectUrls(): void {
    for (const option of this.options()) {
      if (option.pendingFile && option.swatchImageUrl?.startsWith('blob:')) {
        URL.revokeObjectURL(option.swatchImageUrl);
      }
    }
  }

  protected keepFocusInEditor(event: Event): void {
    if (!(event instanceof KeyboardEvent) || event.key !== 'Tab') return;
    const drawer = event.currentTarget as HTMLElement;
    const controls = Array.from(drawer.querySelectorAll<HTMLElement>('button, input, select, textarea, a[href], [tabindex]'))
      .filter((element) => this.interactivity.isTabbable(element) && this.interactivity.isFocusable(element));
    const first = controls[0];
    const last = controls.at(-1);
    const active = this.document.activeElement;
    if (event.shiftKey && (active === first || active === this.editorHeading()?.nativeElement)) {
      event.preventDefault();
      last?.focus();
    } else if (!event.shiftKey && active === last) {
      event.preventDefault();
      first?.focus();
    }
  }

  private focusEditor(): void {
    this.document.defaultView?.requestAnimationFrame(() => this.editorHeading()?.nativeElement.focus());
  }

  protected autoCode(event: Event, kind: EditorKind): void {
    if (this.codeEdited || (kind === 'attribute' ? this.selectedAttribute() : this.selectedSet())) return;
    const code = attributeCatalogCode((event.target as HTMLInputElement).value);
    if (kind === 'attribute') this.attrForm.code().value.set(code);
    else this.setForm.code().value.set(code);
  }

  protected markCodeEdited(): void { this.codeEdited = true; }

  protected setDisplayMode(mode: SwatchDisplayModeDto): void {
    if (!this.canEditSchema() || this.busy() || !this.isSelectType()) return;
    this.attrModel.update((current) => ({ ...current, displayMode: mode }));
  }

  protected toggleValue(attribute: AdminAttributeDefinitionDto, field: ToggleField): boolean {
    return this.toggles().get(this.toggleKey(attribute.id, field)) ?? attribute[field];
  }

  protected pendingToggle(attribute: AdminAttributeDefinitionDto, field: ToggleField): boolean {
    return this.toggles().has(this.toggleKey(attribute.id, field));
  }

  protected async toggleAttribute(attribute: AdminAttributeDefinitionDto, field: ToggleField, event: MatSlideToggleChange): Promise<void> {
    const old = this.toggleValue(attribute, field);
    if (!this.canEditSchema() || this.pendingToggle(attribute, field)) {
      event.source.checked = old;
      return;
    }
    const value = event.checked;
    if (old === value) return;
    const key = this.toggleKey(attribute.id, field);
    const version = (this.versions.get(key) ?? 0) + 1;
    this.versions.set(key, version);
    if (!await this.persistToggle(attribute.id, field, value)) {
      event.source.checked = old;
      return;
    }
    const name = this.label(attribute.label_i18n, attribute.code);
    const message = field === 'is_filterable'
      ? value ? `« ${name} » est proposé comme filtre.` : `« ${name} » n'est plus proposé comme filtre.`
      : value ? `« ${name} » est pris en compte dans la recherche.` : `« ${name} » est retiré de la recherche.`;
    this.snack.open(message, 'Annuler', { duration: 6500 }).onAction().pipe(take(1)).subscribe(() => {
      if (this.canEditSchema() && this.versions.get(key) === version && !this.toggles().has(key)) {
        this.versions.set(key, version + 1);
        void this.persistToggle(attribute.id, field, old).then((saved) => {
          if (saved) this.snack.open('Modification annulée.', undefined, { duration: 3500 });
        });
      }
    });
  }

  private toggleKey(id: string, field: ToggleField): string { return `${id}:${field}`; }

  private async persistToggle(id: string, field: ToggleField, value: boolean): Promise<boolean> {
    const key = this.toggleKey(id, field);
    this.error.set('');
    this.toggles.update((map) => new Map(map).set(key, value));
    try {
      const updated = await firstValueFrom(this.api.updateAdminAttribute(id, { [field]: value }));
      this.attributesResource.update((data) => data && {
        items: data.items.map((row) => row.id === id ? { ...row, [field]: updated[field] } : row),
      });
      return true;
    } catch {
      this.error.set("Le changement n’a pas été enregistré. La valeur précédente est rétablie.");
      return false;
    } finally {
      this.toggles.update((map) => {
        const next = new Map(map);
        next.delete(key);
        return next;
      });
    }
  }

  protected displayColorSwatch(option: AdminAttributeOptionDto): string | null {
    return option.swatch_type === 'color' && FULL_HEX_RE.test(option.swatch_value ?? '')
      ? option.swatch_value ?? null
      : null;
  }

  protected displayTextSwatch(option: AdminAttributeOptionDto): string {
    if (option.swatch_type === 'text' && option.swatch_value?.trim()) {
      return option.swatch_value.trim();
    }
    return this.label(option.label_i18n, option.code);
  }

  protected draftColorValue(option: AttributeOptionDraft): string {
    return normalizeHex(option.swatchValue) ?? '#111111';
  }

  protected optionHexInvalid(option: AttributeOptionDraft): boolean {
    return option.swatchType === 'color' && !!option.swatchValue.trim() && !normalizeHex(option.swatchValue);
  }

  protected optionTextTooLong(option: AttributeOptionDraft): boolean {
    return option.swatchType === 'text' && option.swatchValue.trim().length > 16;
  }

  protected setOptionSwatchType(index: number, type: OptionSwatchTypeDto): void {
    if (!this.canEditSchema() || this.busy() || this.anyOptionUploading()) return;
    this.options.update((list) => list.map((item, idx) => {
      if (idx !== index) return item;
      const swatchValue = type === 'color'
        ? normalizeHex(item.swatchValue) ?? '#111111'
        : type === 'text'
          ? (HEX_COLOR_RE.test(item.swatchValue) ? '' : item.swatchValue.slice(0, 16))
          : item.swatchValue;
      return { ...item, swatchType: type, swatchValue };
    }));
  }

  protected setOptionColorPicker(index: number, event: Event): void {
    const hex = (event.target as HTMLInputElement).value;
    this.options.update((list) => list.map((item, idx) =>
      idx === index ? { ...item, swatchType: 'color', swatchValue: hex.toLowerCase() } : item,
    ));
  }

  protected async onSwatchFileSelected(index: number, event: Event): Promise<void> {
    const input = event.target as HTMLInputElement;
    const file = input.files?.[0];
    input.value = '';
    if (!file || !this.canEditSchema() || this.busy()) return;

    const option = this.options()[index];
    const attr = this.selectedAttribute();
    if (!option) return;

    // Existing saved option: upload immediately via dedicated endpoint (two-save model).
    if (attr && option.id) {
      const targetAttrId = attr.id;
      const targetOptionId = option.id;
      this.editorError.set('');
      this.setOptionUploadingById(targetOptionId, true);
      try {
        const updated = await firstValueFrom(
          this.api.uploadAdminAttributeOptionSwatchImage(targetAttrId, targetOptionId, { file }),
        );
        if (this.selectedAttribute()?.id === targetAttrId) {
          this.options.update((list) => list.map((item) =>
            item.id === targetOptionId ? {
              ...item,
              swatchType: updated.swatch_type,
              swatchValue: updated.swatch_value ?? '',
              swatchImageUrl: updated.swatch_image_url ?? null,
              pendingFile: null,
              uploading: false,
            } : item,
          ));
        }
        this.syncOptionInResources(targetAttrId, updated);
        this.snack.open(`Image de pastille mise à jour pour « ${option.label} ».`, undefined, { duration: 4000 });
      } catch (err) {
        if (this.selectedAttribute()?.id === targetAttrId) {
          this.editorError.set(translateAdminApiError(err, "Impossible d'envoyer l'image de pastille."));
          this.setOptionUploadingById(targetOptionId, false);
        }
      }
      return;
    }

    // Unsaved draft option: keep file locally until attribute save.
    if (option.pendingFile && option.swatchImageUrl?.startsWith('blob:')) {
      URL.revokeObjectURL(option.swatchImageUrl);
    }
    const previewUrl = URL.createObjectURL(file);
    this.options.update((list) => list.map((item, idx) =>
      idx === index ? { ...item, swatchType: 'image', swatchImageUrl: previewUrl, pendingFile: file } : item,
    ));
  }

  protected async removeSwatchImage(index: number): Promise<void> {
    if (!this.canEditSchema() || this.busy()) return;
    const option = this.options()[index];
    const attr = this.selectedAttribute();
    if (!option) return;

    if (attr && option.id && !option.pendingFile) {
      const targetAttrId = attr.id;
      const targetOptionId = option.id;
      this.editorError.set('');
      this.setOptionUploadingById(targetOptionId, true);
      try {
        const updated = await firstValueFrom(
          this.api.deleteAdminAttributeOptionSwatchImage(targetAttrId, targetOptionId),
        );
        if (this.selectedAttribute()?.id === targetAttrId) {
          this.options.update((list) => list.map((item) =>
            item.id === targetOptionId ? {
              ...item,
              swatchType: updated.swatch_type,
              swatchValue: updated.swatch_value ?? '',
              swatchImageUrl: updated.swatch_image_url ?? null,
              pendingFile: null,
              uploading: false,
            } : item,
          ));
        }
        this.syncOptionInResources(targetAttrId, updated);
        this.snack.open(`Image retirée pour « ${option.label} ».`, undefined, { duration: 3500 });
      } catch (err) {
        if (this.selectedAttribute()?.id === targetAttrId) {
          this.editorError.set(translateAdminApiError(err, "Impossible de retirer l'image de pastille."));
          this.setOptionUploadingById(targetOptionId, false);
        }
      }
      return;
    }

    if (option.swatchImageUrl?.startsWith('blob:')) {
      URL.revokeObjectURL(option.swatchImageUrl);
    }
    this.options.update((list) => list.map((item, idx) =>
      idx === index ? { ...item, swatchImageUrl: null, pendingFile: null } : item,
    ));
  }

  private setOptionUploadingById(optionId: string, uploading: boolean): void {
    this.options.update((list) => list.map((item) =>
      item.id === optionId ? { ...item, uploading } : item,
    ));
  }

  private syncOptionInResources(attributeId: string, updated: AdminAttributeOptionDto): void {
    this.selectedAttribute.update((current) => current && current.id === attributeId
      ? { ...current, options: current.options.map((opt) => opt.id === updated.id ? updated : opt) }
      : current);
    this.attributesResource.update((data) => data && {
      items: data.items.map((attr) => attr.id === attributeId
        ? { ...attr, options: attr.options.map((opt) => opt.id === updated.id ? updated : opt) }
        : attr),
    });
  }

  protected memberIndex(id: string): number {
    return this.members().findIndex((member) => member.id === id);
  }

  protected addOption(): void {
    if (!this.canEditSchema() || !this.supportsOptions() || this.anyOptionUploading()) return;
    const option = this.optionModel();
    const label = option.label.trim();
    const code = option.code.trim() || optionCatalogCode(label);
    if (!label || !code || this.optionForm().invalid()) return;
    if (this.options().some((entry) => entry.code === code)) {
      this.editorError.set('Ce code de valeur est déjà utilisé.');
      return;
    }
    const mode = this.attrModel().displayMode;
    const swatchType: OptionSwatchTypeDto = mode === 'visual_swatch' ? 'color' : 'text';
    const swatchValue = swatchType === 'color'
      ? normalizeHex(option.swatchHex) ?? '#111111'
      : option.swatchText.trim().slice(0, 16);
    this.options.update((list) => [...list, {
      id: null,
      code,
      label,
      swatchType,
      swatchValue,
      swatchImageUrl: null,
      pendingFile: null,
      uploading: false,
    }]);
    this.optionForm().reset(EMPTY_OPTION);
    this.editorError.set('');
    this.announcement.set(`Valeur « ${label} » ajoutée.`);
  }

  protected async removeOption(index: number): Promise<void> {
    if (!this.canEditSchema() || this.anyOptionUploading()) return;
    const option = this.options()[index];
    if (!option) return;
    if (!await this.confirm.confirm({
      title: `Supprimer « ${option.label} » ?`,
      message: 'Enregistrez pour retirer cette valeur. Les valeurs utilisées par un produit sont protégées.',
      confirmLabel: 'Supprimer',
      destructive: true,
    })) return;
    if (option.swatchImageUrl?.startsWith('blob:')) {
      URL.revokeObjectURL(option.swatchImageUrl);
    }
    this.options.update((list) => list.filter((entry) => entry.code !== option.code));
    this.announcement.set(`Valeur « ${option.label} » retirée.`);
  }

  protected dropOption(event: CdkDragDrop<AttributeOptionDraft[]>): void {
    this.reorderOptions(event.previousIndex, event.currentIndex);
  }

  protected reorderOptions(from: number, to: number): void {
    if (!this.canEditSchema() || this.anyOptionUploading() || from === to || to < 0 || to >= this.options().length) return;
    const copy = [...this.options()];
    moveItemInArray(copy, from, to);
    this.options.set(copy);
    this.announcement.set(`Valeur « ${copy[to].label} » déplacée en position ${to + 1} sur ${copy.length}.`);
  }

  protected async saveAttribute(event: Event): Promise<void> {
    event.preventDefault();
    if (!this.canEditSchema() || this.busy() || this.anyOptionUploading() || this.attrForm().invalid()) return;
    const draft = this.attrModel();
    const filterError = this.filterError();
    if (filterError) {
      this.editorError.set(filterError);
      return;
    }
    if (!draft.label.trim() || this.options().some(({ label }) => !label.trim())) {
      this.editorError.set('Renseignez le libellé et le nom de chaque valeur.');
      return;
    }
    for (const option of this.options()) {
      if (this.optionHexInvalid(option)) {
        this.editorError.set(`Code couleur invalide pour « ${option.label} » (format attendu : #rrggbb).`);
        return;
      }
      if (this.optionTextTooLong(option)) {
        this.editorError.set(`Le libellé court de « ${option.label} » ne peut pas dépasser 16 caractères.`);
        return;
      }
      if (option.swatchType === 'image' && !option.swatchImageUrl && !option.pendingFile) {
        const existingOpt = this.selectedAttribute()?.options.find((o) => o.code === option.code);
        if (existingOpt?.swatch_type !== 'image' || !existingOpt.swatch_value) {
          this.editorError.set(`Choisissez une image pour « ${option.label} » ou revenez à Couleur / Texte.`);
          return;
        }
      }
    }
    this.busy.set(true);
    this.editorError.set('');
    try {
      const selected = this.selectedAttribute();
      const selectOnly = draft.dataType === 'select';
      const filterable = FILTERABLE_DATA_TYPES.includes(draft.dataType);
      const common = {
        label_i18n: { ...selected?.label_i18n, fr: draft.label.trim(), 'fr-FR': draft.label.trim() },
        is_filterable: filterable && draft.filterable,
        is_filterable_in_search: filterable && draft.searchFilterable,
        ...(filterable ? { facet_position: Math.trunc(draft.facetPosition) } : {}),
        is_searchable: draft.searchable,
        is_required: draft.required,
        is_variant_axis: selectOnly && !draft.translatable ? draft.isVariantAxis : false,
        display_mode: selectOnly ? draft.displayMode : ('dropdown' as SwatchDisplayModeDto),
        update_preview_image: selectOnly ? draft.updatePreviewImage : false,
        use_product_image_for_swatch: selectOnly ? draft.useProductImageForSwatch : false,
        show_in_product_list: selectOnly ? draft.showInProductList : false,
      };
      const attribute = selected
        ? await firstValueFrom(this.api.updateAdminAttribute(selected.id, common))
        : await firstValueFrom(this.api.createAdminAttribute({
          ...common,
          code: draft.code,
          data_type: draft.dataType,
          is_translatable: draft.translatable,
        }));
      this.selectedAttribute.set({ ...attribute, product_count: selected?.product_count ?? 0 });
      const uploadWarning = await this.saveOptions(attribute);
      this.attributesResource.reload();
      this.setsResource.reload();
      if (uploadWarning) {
        this.editorError.set(uploadWarning);
        return;
      }
      this.snack.open(`« ${draft.label} » enregistré.`, undefined, { duration: 4500 });
      this.busy.set(false);
      this.closeEditor();
    } catch (err) {
      this.editorError.set(
        translateAdminApiError(
          err,
          "Impossible d’enregistrer toutes les valeurs. Vérifiez leurs libellés et les produits qui les utilisent, puis réessayez.",
        ),
      );
      this.attributesResource.reload();
    } finally {
      this.busy.set(false);
    }
  }

  private async saveOptions(attribute: AdminAttributeDefinitionDto): Promise<string | null> {
    if (!this.supportsOptions()) return null;
    const existing = new Map(attribute.options.map((option) => [option.code, option]));
    const failedUploads: string[] = [];
    for (const [index, option] of this.options().entries()) {
      const current = existing.get(option.code);
      const label = option.label.trim();
      const sortOrder = index * 10;
      const payload = {
        label_i18n: { ...current?.label_i18n, fr: label, 'fr-FR': label },
        sort_order: sortOrder,
      };

      const isImageWithExistingBlob = option.swatchType === 'image' && current?.swatch_type === 'image';
      const type: OptionSwatchTypeDto = option.swatchType === 'image'
        ? (isImageWithExistingBlob || option.pendingFile ? 'image' : 'text')
        : option.swatchType;
      const swatch = type === 'color'
        ? (normalizeHex(option.swatchValue) ?? null)
        : type === 'text'
          ? (option.swatchValue.trim().slice(0, 16) || null)
          : (current?.swatch_value ?? null);

      const visualChanged = current
        ? current.swatch_type !== type || (type !== 'image' && (current.swatch_value ?? null) !== swatch)
        : true;

      let savedId = current?.id ?? null;
      if (!current) {
        const created = await firstValueFrom(this.api.createAdminAttributeOption(attribute.id, {
          ...payload,
          code: option.code,
          swatch_type: type === 'image' ? 'text' : type,
          swatch_value: type === 'image' ? null : swatch,
        }));
        savedId = created.id;
      } else if (label !== this.label(current.label_i18n, current.code) || current.sort_order !== sortOrder || visualChanged) {
        await firstValueFrom(this.api.updateAdminAttributeOption(attribute.id, current.id, {
          ...payload,
          ...(visualChanged && type !== 'image' && {
            swatch_type: type,
            swatch_value: swatch,
            clear_swatch_value: !swatch,
          }),
        }));
      }

      if (option.pendingFile && savedId) {
        try {
          await firstValueFrom(
            this.api.uploadAdminAttributeOptionSwatchImage(attribute.id, savedId, { file: option.pendingFile }),
          );
        } catch {
          failedUploads.push(label);
        }
      }
      existing.delete(option.code);
    }
    for (const { id } of existing.values()) {
      await firstValueFrom(this.api.deleteAdminAttributeOption(attribute.id, id));
    }
    if (failedUploads.length) {
      return `L'attribut et ses valeurs sont enregistrés, mais l'image n'a pas pu être envoyée pour : ${failedUploads.join(', ')}.`;
    }
    return null;
  }

  protected async saveSet(event: Event): Promise<void> {
    event.preventDefault();
    if (!this.canEditSchema() || this.busy() || this.setForm().invalid()) return;
    const draft = this.setModel();
    if (!draft.name.trim()) return;
    const original = this.selectedSet();
    const existing = new Map(original?.items.map((item) => [item.attribute_id, item]));
    const items: AdminAttributeSetItemInputDto[] = this.members().filter((member) => member.chosen).map(({ id: attribute_id }, index) => {
      const former = existing.get(attribute_id);
      return { attribute_id, group_name: former?.group_name ?? 'general', sort_order: former?.sort_order ?? index * 10 };
    });
    this.busy.set(true);
    this.editorError.set('');
    try {
      const body = { name: draft.name.trim(), items };
      if (original) await firstValueFrom(this.api.updateAdminAttributeSet(original.id, body));
      else await firstValueFrom(this.api.createAdminAttributeSet({ ...body, code: draft.code }));
      this.setsResource.reload();
      this.snack.open(`« ${draft.name} » enregistré.`, undefined, { duration: 4500 });
      this.busy.set(false);
      this.closeEditor();
    } catch {
      this.editorError.set("Impossible d’enregistrer ce jeu d’attributs.");
    } finally {
      this.busy.set(false);
    }
  }

  protected async deleteCurrent(kind: EditorKind): Promise<void> {
    if (!this.canEditSchema() || this.busy()) return;
    const target = kind === 'attribute' ? this.selectedAttribute() : this.selectedSet();
    if (!target || target.product_count) return;
    const name = kind === 'attribute' ? this.attrModel().label : this.setModel().name;
    if (!await this.confirm.confirm({
      title: `Supprimer « ${name} » ?`, message: 'Cette suppression est définitive.',
      confirmLabel: 'Supprimer définitivement', destructive: true,
    })) return;
    this.busy.set(true);
    this.editorError.set('');
    try {
      await firstValueFrom(kind === 'attribute' ? this.api.deleteAdminAttribute(target.id) : this.api.deleteAdminAttributeSet(target.id));
      this.attributesResource.reload();
      this.setsResource.reload();
      this.snack.open(`« ${name} » supprimé.`, undefined, { duration: 4500 });
      this.busy.set(false);
      this.closeEditor();
    } catch {
      this.editorError.set('La suppression est impossible tant que des produits utilisent cet élément.');
    } finally {
      this.busy.set(false);
    }
  }
}
