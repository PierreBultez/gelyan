import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { TestBed } from '@angular/core/testing';
import { MAT_DIALOG_DATA, MatDialogRef } from '@angular/material/dialog';

import { AttachVariantDialogComponent, type AttachVariantDialogData } from './attach-variant-dialog.component';

const dialogData: AttachVariantDialogData = {
  productId: 'prod-cfg',
  productName: 'Hoodie Essentiel',
  attributeSetName: 'Vêtements',
  axes: [
    { attribute_id: 'attr-color', attribute_code: 'color', display_mode: 'visual_swatch', label_i18n: { 'fr-FR': 'Couleur' }, position: 0 },
    { attribute_id: 'attr-size', attribute_code: 'size', display_mode: 'text_swatch', label_i18n: { 'fr-FR': 'Taille' }, position: 1 },
  ],
  allAttributes: [
    {
      id: 'attr-color', code: 'color', data_type: 'select', display_mode: 'visual_swatch',
      is_filterable: true, is_filterable_in_search: true, facet_position: 30, is_required: false, is_searchable: true, is_translatable: false,
      is_variant_axis: true, show_in_product_list: true, update_preview_image: true,
      use_product_image_for_swatch: false, sort_order: 10, created_at: '2026-01-01T00:00:00Z',
      label_i18n: { 'fr-FR': 'Couleur' },
      options: [{ id: 'o1', attribute_id: 'attr-color', code: 'noir', label_i18n: { 'fr-FR': 'Noir' }, sort_order: 10, swatch_type: 'color', swatch_value: '#111111' }],
    },
    {
      id: 'attr-size', code: 'size', data_type: 'select', display_mode: 'text_swatch',
      is_filterable: true, is_filterable_in_search: true, facet_position: 30, is_required: false, is_searchable: false, is_translatable: false,
      is_variant_axis: true, show_in_product_list: false, update_preview_image: false,
      use_product_image_for_swatch: false, sort_order: 20, created_at: '2026-01-01T00:00:00Z',
      label_i18n: { 'fr-FR': 'Taille' },
      options: [{ id: 'o2', attribute_id: 'attr-size', code: 'm', label_i18n: { 'fr-FR': 'M' }, sort_order: 10, swatch_type: 'text', swatch_value: 'M' }],
    },
  ],
};

describe('AttachVariantDialogComponent', () => {
  let http: HttpTestingController;
  let close: ReturnType<typeof vi.fn>;

  beforeEach(() => {
    close = vi.fn();
    TestBed.configureTestingModule({
      providers: [
        provideHttpClient(),
        provideHttpClientTesting(),
        { provide: MAT_DIALOG_DATA, useValue: dialogData },
        { provide: MatDialogRef, useValue: { close } },
      ],
    });
    http = TestBed.inject(HttpTestingController);
  });

  afterEach(() => http.verify());

  it('shows compatibility badges, disables incompatible candidates and attaches selected ones', async () => {
    const fixture = TestBed.createComponent(AttachVariantDialogComponent);
    fixture.detectChanges();

    const req = http.expectOne('/api/admin/v1/products/prod-cfg/attachable-candidates?limit=30');
    req.flush({
      items: [
        {
          id: 'cand-ok', sku: 'KPG-OK', name: 'Hoodie OK', product_type: 'simple', status: 'draft',
          has_all_axis_values: true, combination_available: true, missing_axis_codes: [],
          option_values: { color: 'noir', size: 'm' },
        },
        {
          id: 'cand-dup', sku: 'KPG-DUP', name: 'Hoodie Doublon', product_type: 'simple', status: 'draft',
          has_all_axis_values: true, combination_available: false, missing_axis_codes: [],
          option_values: { color: 'noir', size: 'm' },
        },
        {
          id: 'cand-miss', sku: 'KPG-MISS', name: 'Hoodie Sans Taille', product_type: 'simple', status: 'draft',
          has_all_axis_values: false, combination_available: false, missing_axis_codes: ['size'],
          option_values: { color: 'noir' },
        },
      ],
    });
    await fixture.whenStable();
    fixture.detectChanges();

    const root = fixture.nativeElement as HTMLElement;
    expect(root.textContent).toContain('3 produits trouvés · 1 compatible');
    expect(root.textContent).toContain('Compatible');
    expect(root.textContent).toContain('Combinaison déjà utilisée');
    expect(root.textContent).toContain('Axe manquant : Taille');

    const checkboxes = root.querySelectorAll<HTMLInputElement>('input[type="checkbox"]');
    expect(checkboxes[0].disabled).toBe(false);
    expect(checkboxes[1].disabled).toBe(true);
    expect(checkboxes[2].disabled).toBe(true);

    checkboxes[0].click();
    fixture.detectChanges();

    const submit = Array.from(root.querySelectorAll<HTMLButtonElement>('button')).find((b) =>
      b.textContent?.includes('Associer 1 produit'),
    )!;
    submit.click();

    const attachReq = http.expectOne('/api/admin/v1/products/prod-cfg/variants/attach');
    expect(attachReq.request.method).toBe('POST');
    expect(attachReq.request.body).toEqual({ product_ids: ['cand-ok'] });
    attachReq.flush({ axes: [], variants: [] });
    await fixture.whenStable();
    expect(close).toHaveBeenCalledWith(true);
  });
});
