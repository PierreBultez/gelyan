import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { TestBed } from '@angular/core/testing';
import { MatSnackBar } from '@angular/material/snack-bar';
import { provideRouter } from '@angular/router';
import { Subject } from 'rxjs';

import { AdminAuthService } from '../core/admin-auth.service';
import { ConfirmActionService } from '../core/confirm-action.service';
import { AttributesPageComponent, filterBlocker } from './attributes-page.component';

describe('filterBlocker (P14F-011, P14F-046)', () => {
  it('reserves the built-in facet codes and the campaign parameters', () => {
    for (const code of ['price', 'category', 'in_stock']) {
      expect(filterBlocker('select', code)).toContain('réservé');
    }
    for (const code of ['utm_source', 'utm_custom', 'gclid', 'fbclid', 'msclkid', 'mc_cid', 'mc_eid']) {
      expect(filterBlocker('select', code)).toContain('paramètres de campagne');
    }
    expect(filterBlocker('select', 'utmost')).toBeNull();
    expect(filterBlocker('select', 'color')).toBeNull();
  });
});

describe('AttributesPageComponent', () => {
  const attribute = {
    id: 'color', code: 'couleur', data_type: 'select', label_i18n: { 'fr-FR': 'Couleur' },
    is_filterable: true, is_searchable: true, is_required: false, is_translatable: true, product_count: 7,
    options: [
      { id: 'black', code: 'noir', label_i18n: { fr: 'Noir' }, swatch_type: 'color', swatch_value: '#000000', sort_order: 0 },
      { id: 'red', code: 'rouge', label_i18n: { fr: 'Rouge' }, swatch_type: 'color', swatch_value: '#ff0000', sort_order: 10 },
    ],
  };
  let http: HttpTestingController;
  const action = new Subject<void>();
  const open = vi.fn(() => ({ onAction: () => action.asObservable() }));

  async function render(role: 'super_admin' | 'operator', data = attribute) {
    open.mockClear();
    await TestBed.configureTestingModule({
      imports: [AttributesPageComponent],
      providers: [
        provideRouter([]), provideHttpClient(), provideHttpClientTesting(),
        { provide: AdminAuthService, useValue: { canWriteCatalogSchema: () => role !== 'operator' } },
        { provide: MatSnackBar, useValue: { open } },
        { provide: ConfirmActionService, useValue: { confirm: async () => true } },
      ],
    }).compileComponents();
    http = TestBed.inject(HttpTestingController);
    const fixture = TestBed.createComponent(AttributesPageComponent);
    fixture.detectChanges();
    http.expectOne('/api/admin/v1/attributes').flush({ items: [data] });
    http.expectOne('/api/admin/v1/attribute-sets').flush({ items: [] });
    await fixture.whenStable();
    fixture.detectChanges();
    return { fixture, root: fixture.nativeElement as HTMLElement };
  }

  function button(root: ParentNode, label: string): HTMLButtonElement {
    return Array.from(root.querySelectorAll('button')).find((candidate) => candidate.textContent?.trim() === label)!;
  }

  afterEach(() => http?.verify());

  it('lets an operator open a read-only drawer and disables all schema writes', async () => {
    const { fixture, root } = await render('operator');
    expect(root.textContent).toContain('Mode lecture seule');
    expect(button(root, 'Nouvel attribut')).toBeUndefined();
    expect(root.querySelector<HTMLButtonElement>('table button[role=switch]')?.disabled).toBe(true);
    root.querySelector<HTMLButtonElement>('td button')!.click();
    fixture.detectChanges();
    const drawer = root.querySelector('mat-sidenav')!;
    expect(drawer.querySelector<HTMLInputElement>('input')?.disabled).toBe(true);
    expect(button(drawer, 'Enregistrer')).toBeUndefined();
  });

  it('persists toggles immediately, offers undo and restores the previous value on failure', async () => {
    const { fixture, root } = await render('super_admin');
    const filter = () => root.querySelector<HTMLButtonElement>('table button[aria-label^="Filtre"]')!;
    expect(filter().getAttribute('aria-checked')).toBe('true');
    filter().click();
    let req = http.expectOne('/api/admin/v1/attributes/color');
    expect(req.request.method).toBe('PATCH');
    expect(req.request.body).toEqual({ is_filterable: false });
    req.flush({ ...attribute, is_filterable: false });
    await fixture.whenStable();
    fixture.detectChanges();
    expect(filter().getAttribute('aria-checked')).toBe('false');
    expect(open).toHaveBeenCalledWith(expect.stringContaining("n'est plus proposé comme filtre"), 'Annuler', expect.anything());
    action.next();
    req = http.expectOne('/api/admin/v1/attributes/color');
    expect(req.request.body).toEqual({ is_filterable: true });
    req.flush(attribute);
    await fixture.whenStable();
    fixture.detectChanges();
    expect(filter().getAttribute('aria-checked')).toBe('true');
    filter().click();
    http.expectOne('/api/admin/v1/attributes/color').flush({}, { status: 422, statusText: 'Unprocessable Entity' });
    await fixture.whenStable();
    fixture.detectChanges();
    expect(filter().getAttribute('aria-checked')).toBe('true');
    expect(root.textContent).toContain('La valeur précédente est rétablie.');
  });

  it('generates the creation code, locks existing codes, and reorders values from the keyboard', async () => {
    const { fixture, root } = await render('super_admin');
    button(root, 'Nouvel attribut').click();
    fixture.detectChanges();
    const drawer = root.querySelector('mat-sidenav')!;
    const inputs = drawer.querySelectorAll<HTMLInputElement>('input');
    inputs[0].value = 'Épaisseur';
    inputs[0].dispatchEvent(new Event('input'));
    fixture.detectChanges();
    expect(inputs[1].value).toBe('epaisseur');
    expect(inputs[1].disabled).toBe(false);
    drawer.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
    fixture.detectChanges();
    root.querySelector<HTMLButtonElement>('td button')!.click();
    fixture.detectChanges();
    expect(drawer.querySelectorAll<HTMLInputElement>('input')[1].disabled).toBe(true);
    expect(button(drawer, 'Supprimer').disabled).toBe(false); // option controls remain editable
    expect(drawer.querySelector<HTMLButtonElement>('footer button')?.disabled).toBe(true);
    drawer.querySelector<HTMLButtonElement>('[aria-label="Monter Rouge"]')!.click();
    fixture.detectChanges();
    expect(drawer.querySelector('[aria-live="polite"]')?.textContent).toContain('Valeur « Rouge » déplacée en position 1 sur 2.');
    expect(Array.from(drawer.querySelectorAll('li input[matinput]')).map((input) => (input as HTMLInputElement).value)).toEqual(['Rouge', 'Noir']);
  });

  it('keeps an image swatch when editing its label', async () => {
    const source = {
      ...attribute,
      options: [
        { ...attribute.options[0], swatch_type: 'image', swatch_value: 'swatches/color/black/test.webp' },
        attribute.options[1],
      ],
    };
    const { fixture, root } = await render('super_admin', source);
    root.querySelector<HTMLButtonElement>('td button')!.click();
    fixture.detectChanges();
    const drawer = root.querySelector('mat-sidenav')!;
    const label = drawer.querySelector<HTMLInputElement>('li input[matinput]')!;
    label.value = 'Noir profond';
    label.dispatchEvent(new Event('input'));
    fixture.detectChanges();
    button(drawer, 'Enregistrer').click();
    http.expectOne('/api/admin/v1/attributes/color').flush(source);
    await Promise.resolve();
    const option = http.expectOne('/api/admin/v1/attributes/color/options/black');
    expect(option.request.body).toEqual({ label_i18n: { fr: 'Noir profond', 'fr-FR': 'Noir profond' }, sort_order: 0 });
    option.flush(source.options[0]);
    await Promise.resolve();
    fixture.detectChanges();
    http.match((request) => request.method === 'GET').forEach((request) =>
      request.flush({ items: request.request.url.endsWith('/attributes') ? [source] : [] }));
    await fixture.whenStable();
  });

  it('translates 409 attribute_used_as_variant_axis and uploads/removes swatch images', async () => {
    const visualAttr = {
      ...attribute,
      display_mode: 'visual_swatch',
      is_variant_axis: true,
      update_preview_image: true,
      use_product_image_for_swatch: false,
      show_in_product_list: true,
      options: [
        { ...attribute.options[0], swatch_type: 'image', swatch_value: 'swatches/color/black/v1.webp', swatch_image_url: '/media/swatches/color/black/v1.webp' },
        attribute.options[1],
      ],
    };
    const { fixture, root } = await render('super_admin', visualAttr);
    expect(root.textContent).toContain('Pastilles visuelles');
    root.querySelector<HTMLButtonElement>('td button')!.click();
    fixture.detectChanges();
    const drawer = root.querySelector('mat-sidenav')!;

    // Remove existing swatch image via DELETE endpoint
    const removeBtn = drawer.querySelector<HTMLButtonElement>('[aria-label="Retirer l’image de Noir"]')!;
    expect(removeBtn).toBeTruthy();
    removeBtn.click();
    const delReq = http.expectOne('/api/admin/v1/attributes/color/options/black/swatch-image');
    expect(delReq.request.method).toBe('DELETE');
    delReq.flush({ ...visualAttr.options[0], swatch_type: 'text', swatch_value: null, swatch_image_url: null });
    await fixture.whenStable();
    fixture.detectChanges();

    // Save fails with 409 attribute_used_as_variant_axis -> French error
    button(drawer, 'Enregistrer').click();
    const patchReq = http.expectOne('/api/admin/v1/attributes/color');
    patchReq.flush(
      { type: 'urn:gelyan:error:attribute_used_as_variant_axis', title: 'Conflict' },
      { status: 409, statusText: 'Conflict' },
    );
    await Promise.resolve();
    fixture.detectChanges();
    TestBed.tick();
    http.match((request) => request.method === 'GET').forEach((request) =>
      request.flush({ items: request.request.url.endsWith('/attributes') ? [visualAttr] : [] }));
    await Promise.resolve();
    fixture.detectChanges();
    expect(drawer.textContent).toContain('Cet attribut est utilisé comme axe de variante');
  });

  it('uploads a swatch image, blocks saving an image option without a file (M5), and guards text_swatch on color options (M6)', async () => {
    const visualAttr = {
      ...attribute,
      display_mode: 'visual_swatch',
      is_variant_axis: true,
      options: [
        { ...attribute.options[0], swatch_type: 'color', swatch_value: '#000000' },
        attribute.options[1],
      ],
    };
    const { fixture, root } = await render('super_admin', visualAttr);
    root.querySelector<HTMLButtonElement>('td button')!.click();
    fixture.detectChanges();
    const drawer = root.querySelector('mat-sidenav')!;

    // Switch option 1 from Couleur to Image -> saving without file must be blocked (M5)
    const imageBtn = Array.from(drawer.querySelectorAll<HTMLButtonElement>('button')).find(
      (b) => b.textContent?.trim() === 'Image',
    )!;
    imageBtn.click();
    fixture.detectChanges();
    button(drawer, 'Enregistrer').click();
    fixture.detectChanges();
    expect(drawer.textContent).toContain('Choisissez une image pour « Noir »');
    http.expectNone('/api/admin/v1/attributes/color');

    // Upload a real file on the existing option -> triggers POST .../swatch-image immediately
    const fileInput = drawer.querySelector<HTMLInputElement>('input[type="file"]')!;
    const file = new File(['fake-webp'], 'velours.webp', { type: 'image/webp' });
    Object.defineProperty(fileInput, 'files', { value: [file], configurable: true });
    fileInput.dispatchEvent(new Event('change'));
    const uploadReq = http.expectOne('/api/admin/v1/attributes/color/options/black/swatch-image');
    expect(uploadReq.request.method).toBe('POST');
    expect(uploadReq.request.body instanceof FormData).toBe(true);
    uploadReq.flush({
      ...visualAttr.options[0],
      swatch_type: 'image',
      swatch_value: 'swatches/color/black/velours.webp',
      swatch_image_url: '/media/swatches/color/black/velours.webp',
    });
    await fixture.whenStable();
    fixture.detectChanges();
    expect(drawer.querySelector('img[src="/media/swatches/color/black/velours.webp"]')).not.toBeNull();

    // Switch display_mode to text_swatch -> color option (#ff0000) shows conversion button instead of leaking hex (M6)
    const textSwatchRadio = drawer.querySelector<HTMLInputElement>('input[type="radio"][value="text_swatch"]')!;
    textSwatchRadio.click();
    fixture.detectChanges();
    expect(drawer.textContent).toContain('Définir un libellé court');
    const shortInputs = Array.from(drawer.querySelectorAll<HTMLInputElement>('input[aria-label^="Libellé court"]'));
    expect(shortInputs.some((i) => i.value === '#ff0000')).toBe(false);
  });


  it('saves both filter flags and the filter position (P1.4f)', async () => {
    const source = { ...attribute, is_filterable_in_search: false, facet_position: 30 };
    const { fixture, root } = await render('super_admin', source);
    root.querySelector<HTMLButtonElement>('td button')!.click();
    fixture.detectChanges();
    const drawer = root.querySelector('mat-sidenav')!;
    expect(drawer.querySelector('fieldset[aria-describedby=attr-filter-hint] legend')?.textContent).toContain('Filtres en boutique');
    const search = drawer.querySelector<HTMLButtonElement>('[data-testid=attr-filterable-search] button[role=switch]')!;
    expect(search.getAttribute('aria-checked')).toBe('false');
    search.click();
    const position = drawer.querySelector<HTMLInputElement>('[data-testid=attr-facet-position]')!;
    expect(position.value).toBe('30');
    position.value = '45';
    position.dispatchEvent(new Event('input'));
    fixture.detectChanges();
    button(drawer, 'Enregistrer').click();
    const req = http.expectOne('/api/admin/v1/attributes/color');
    expect(req.request.body).toEqual(expect.objectContaining({
      is_filterable: true,
      is_filterable_in_search: true,
      facet_position: 45,
    }));
    req.flush({ ...source, is_filterable_in_search: true, facet_position: 45 });
    // Answer the option writes and list reloads that follow, without waiting on an open request.
    for (let i = 0; i < 10; i++) {
      await new Promise((resolve) => setTimeout(resolve, 0));
      fixture.detectChanges();
      for (const request of http.match(() => true)) {
        const url = request.request.url;
        if (url.endsWith('/attributes')) request.flush({ items: [source] });
        else if (request.request.method === 'GET') request.flush({ items: [] });
        else request.flush(source.options.find((option) => url.endsWith(option.id)) ?? {});
      }
    }
  });

  it('refuses a filter on a reserved storefront code with an accessible error (P1.4f)', async () => {
    const reserved = { ...attribute, code: 'prix', is_filterable_in_search: true, facet_position: 30 };
    const { fixture, root } = await render('super_admin', reserved);
    // The list's quick toggle is off too (the API would answer 422).
    expect(root.querySelector<HTMLButtonElement>('table button[aria-label^="Filtre"]')?.disabled).toBe(true);
    root.querySelector<HTMLButtonElement>('td button')!.click();
    fixture.detectChanges();
    const drawer = root.querySelector('mat-sidenav')!;
    const error = drawer.querySelector('[data-testid=attr-filter-error]')!;
    expect(error.getAttribute('role')).toBe('alert');
    expect(error.textContent).toContain('« prix » est réservé');
    const toggle = drawer.querySelector<HTMLButtonElement>('[data-testid=attr-filterable] button[role=switch]')!;
    expect(toggle.getAttribute('aria-describedby')).toContain('attr-filter-error');
    button(drawer, 'Enregistrer').click();
    http.expectNone('/api/admin/v1/attributes/color');
  });

  it('disables the filter settings for a text attribute', async () => {
    const text = { ...attribute, data_type: 'text', is_filterable: false, is_filterable_in_search: false, facet_position: 100, options: [] };
    const { fixture, root } = await render('super_admin', text);
    expect(root.querySelector<HTMLButtonElement>('table button[aria-label^="Filtre"]')?.disabled).toBe(true);
    root.querySelector<HTMLButtonElement>('td button')!.click();
    fixture.detectChanges();
    const drawer = root.querySelector('mat-sidenav')!;
    expect(drawer.querySelector('#attr-filter-hint')?.textContent).toContain('Seuls les attributs de type liste');
    expect(drawer.querySelector<HTMLButtonElement>('[data-testid=attr-filterable] button[role=switch]')?.disabled).toBe(true);
  });
});
