import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { signal } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { provideRouter } from '@angular/router';

import { AdminAuthService } from '../core/admin-auth.service';
import { AdminScopeService } from '../core/admin-scope.service';
import { ConfirmActionService } from '../core/confirm-action.service';
import { CategoriesPageComponent, categoryIdAtPoint } from './categories-page.component';

describe('CategoriesPageComponent', () => {
  let httpMock: HttpTestingController;
  let confirmAnswer = true;

  const storeId = '0193c9d1-8f5a-7a32-9b1c-4d5e6f7a8b10';
  const rootId = '0193c9d1-8f5a-7a32-9b1c-4d5e6f7a8b20';
  const childId = '0193c9d1-8f5a-7a32-9b1c-4d5e6f7a8b21';

  beforeEach(async () => {
    await TestBed.configureTestingModule({
      imports: [CategoriesPageComponent],
      providers: [
        provideRouter([]),
        provideHttpClient(),
        provideHttpClientTesting(),
        { provide: ConfirmActionService, useValue: { confirm: async () => confirmAnswer } },
        {
          provide: AdminAuthService,
          useValue: {
            admin: signal({ role_code: 'operator' }).asReadonly(),
            canWriteCatalogSchema: () => false,
          },
        },
        {
          provide: AdminScopeService,
          useValue: {
            allStores: signal([
              {
                id: storeId,
                channel_id: '0193c9d1-8f5a-7a32-9b1c-4d5e6f7a8b09',
                code: 'default_fr',
                name: 'Boutique France',
                locale: 'fr-FR',
                is_default: true,
                is_active: true,
              },
            ]).asReadonly(),
            workingStore: signal({
              id: storeId,
              channel_id: '0193c9d1-8f5a-7a32-9b1c-4d5e6f7a8b09',
              code: 'default_fr',
              name: 'Boutique France',
              locale: 'fr-FR',
              is_default: true,
              is_active: true,
            }).asReadonly(),
          },
        },
      ],
    }).compileComponents();
    httpMock = TestBed.inject(HttpTestingController);
  });

  afterEach(() => {
    httpMock.verify();
  });

  it('sends only dirty fields on category PATCH and disables store root select for operator', async () => {
    const fixture = TestBed.createComponent(CategoriesPageComponent);
    fixture.detectChanges();

    httpMock.expectOne(`/api/admin/v1/categories/tree?store_id=${storeId}`).flush({
      store_id: storeId,
      root_category_id: rootId,
      roots: [
        {
          id: rootId,
          parent_id: null,
          ltree_path: '0193c9d18f5a7a329b1c4d5e6f7a8b20',
          depth: 0,
          position: 0,
          is_active: true,
          include_in_menu: true,
          is_store_root: true,
          name: 'Catalogue',
          slug: 'catalogue',
          canonical_path: null,
          product_count: 0,
          children: [
            {
              id: childId,
              parent_id: rootId,
              ltree_path: '0193c9d18f5a7a329b1c4d5e6f7a8b20.0193c9d18f5a7a329b1c4d5e6f7a8b21',
              depth: 1,
              position: 0,
              is_active: true,
              include_in_menu: true,
              is_store_root: false,
              name: 'Chaussures',
              slug: 'chaussures',
              canonical_path: 'chaussures',
              product_count: 1,
              children: [],
            },
          ],
        },
      ],
    });

    await fixture.whenStable();
    fixture.detectChanges();
    await fixture.whenStable();
    fixture.detectChanges();

    const root = fixture.nativeElement as HTMLElement;
    expect(root.querySelector('a[href="/settings/stores"]')).not.toBeNull();
    expect(root.textContent).not.toContain('ltree');
    expect(root.textContent).not.toContain(rootId);
    expect(root.querySelector('cdk-tree')).not.toBeNull();

    // Edit only the name of the selected root category
    const nameInput: HTMLInputElement = fixture.nativeElement.querySelector('#edit-cat-name');
    nameInput.value = 'Catalogue Principal';
    nameInput.dispatchEvent(new Event('input'));
    fixture.detectChanges();

    const forms = fixture.nativeElement.querySelectorAll('form');
    const editForm = forms[0] as HTMLFormElement;
    editForm.dispatchEvent(new Event('submit'));

    const patchReq = httpMock.expectOne(`/api/admin/v1/categories/${rootId}`);
    expect(patchReq.request.method).toBe('PATCH');
    expect(patchReq.request.body).toEqual({
      store_id: storeId,
      name: 'Catalogue Principal',
    });
    patchReq.flush({
      id: rootId,
      parent_id: null,
      ltree_path: '0193c9d18f5a7a329b1c4d5e6f7a8b20',
      depth: 0,
      position: 0,
      is_active: true,
      include_in_menu: true,
      name: 'Catalogue Principal',
      slug: 'catalogue',
      canonical_path: null,
    });

    await Promise.resolve();
    httpMock.expectOne(`/api/admin/v1/categories/tree?store_id=${storeId}`).flush({
      store_id: storeId,
      root_category_id: rootId,
      roots: [],
    });
    await fixture.whenStable();
  });

  function treeWithSiblings(): Record<string, unknown> {
    const node = (id: string, name: string, parent: string | null, children: unknown[] = []) => ({
      id,
      parent_id: parent,
      ltree_path: id,
      depth: parent ? 1 : 0,
      position: 0,
      is_active: true,
      include_in_menu: true,
      is_store_root: parent === null,
      name,
      slug: name.toLowerCase(),
      canonical_path: parent ? name.toLowerCase() : null,
      product_count: 0,
      children,
    });
    return {
      store_id: storeId,
      root_category_id: rootId,
      roots: [
        node(rootId, 'Catalogue', null, [
          node(childId, 'Chaussures', rootId),
          node(siblingId, 'Sacs', rootId),
          node(thirdId, 'Bijoux', rootId),
        ]),
      ],
    };
  }

  const siblingId = '0193c9d1-8f5a-7a32-9b1c-4d5e6f7a8b22';
  const thirdId = '0193c9d1-8f5a-7a32-9b1c-4d5e6f7a8b23';

  it('reads the drop target from the element under the pointer', () => {
    const host = document.createElement('div');
    host.setAttribute('data-category-id', 'cat-42');
    const inner = document.createElement('span');
    host.appendChild(inner);
    const doc = { elementFromPoint: () => inner } as unknown as Document;
    expect(categoryIdAtPoint(doc, { x: 1, y: 2 })).toBe('cat-42');
    expect(categoryIdAtPoint({ elementFromPoint: () => null } as unknown as Document, { x: 0, y: 0 })).toBeNull();
  });

  it('moves a dragged category UNDER the category it is dropped on, in both drag directions', async () => {
    const fixture = TestBed.createComponent(CategoriesPageComponent);
    fixture.detectChanges();
    httpMock.expectOne(`/api/admin/v1/categories/tree?store_id=${storeId}`).flush(treeWithSiblings());
    await fixture.whenStable();
    fixture.detectChanges();
    await fixture.whenStable();
    fixture.detectChanges();

    const component = fixture.componentInstance as unknown as {
      onDropCategory(event: unknown): Promise<void>;
      flatCategories(): { id: string }[];
    };
    const byId = (id: string) => component.flatCategories().find((c) => c.id === id)!;
    const original = document.elementFromPoint;

    for (const [dragged, target] of [
      [thirdId, childId], // dragged upwards
      [childId, thirdId], // dragged downwards
    ] as const) {
      const targetEl = (fixture.nativeElement as HTMLElement).querySelector(
        `[data-category-id="${target}"]`,
      )!;
      document.elementFromPoint = () => targetEl;
      const pending = component.onDropCategory({
        item: { data: byId(dragged) },
        dropPoint: { x: 10, y: 10 },
      });
      await Promise.resolve();
      await Promise.resolve();
      const req = httpMock.expectOne(`/api/admin/v1/categories/${dragged}/move`);
      expect(req.request.body).toEqual({ store_id: storeId, new_parent_id: target, new_position: 0 });
      req.flush({});
      await new Promise((resolve) => setTimeout(resolve, 0));
      httpMock
        .expectOne(`/api/admin/v1/categories/tree?store_id=${storeId}`)
        .flush(treeWithSiblings());
      await pending;
      await fixture.whenStable();
    }
    document.elementFromPoint = original;
  });

  it('does not move anything when the operator cancels the confirmation', async () => {
    const fixture = TestBed.createComponent(CategoriesPageComponent);
    fixture.detectChanges();
    httpMock.expectOne(`/api/admin/v1/categories/tree?store_id=${storeId}`).flush(treeWithSiblings());
    await fixture.whenStable();
    fixture.detectChanges();
    await fixture.whenStable();
    fixture.detectChanges();

    confirmAnswer = false;
    const component = fixture.componentInstance as unknown as {
      onDropCategory(event: unknown): Promise<void>;
      flatCategories(): { id: string }[];
    };
    const targetEl = (fixture.nativeElement as HTMLElement).querySelector(
      `[data-category-id="${childId}"]`,
    )!;
    const original = document.elementFromPoint;
    document.elementFromPoint = () => targetEl;
    await component.onDropCategory({
      item: { data: component.flatCategories().find((c) => c.id === thirdId) },
      dropPoint: { x: 10, y: 10 },
    });
    document.elementFromPoint = original;
    confirmAnswer = true;
    httpMock.expectNone(`/api/admin/v1/categories/${thirdId}/move`);
  });

  it('highlights the category under the pointer while dragging (green = allowed, red = refused)', async () => {
    const fixture = TestBed.createComponent(CategoriesPageComponent);
    fixture.detectChanges();
    httpMock.expectOne(`/api/admin/v1/categories/tree?store_id=${storeId}`).flush(treeWithSiblings());
    await fixture.whenStable();
    fixture.detectChanges();
    await fixture.whenStable();
    fixture.detectChanges();

    const component = fixture.componentInstance as unknown as {
      onCategoryDragStarted(node: unknown): void;
      onCategoryDragMoved(event: unknown): void;
      onCategoryDragEnded(): void;
      flatCategories(): { id: string }[];
    };
    const root = fixture.nativeElement as HTMLElement;
    const row = (id: string) => root.querySelector(`[data-category-id="${id}"]`) as HTMLElement;
    const hint = () => root.querySelector('[data-testid="drag-hint"]')?.textContent ?? '';
    expect(hint()).toContain('Au clavier');

    const original = document.elementFromPoint;
    try {
      component.onCategoryDragStarted(component.flatCategories().find((c) => c.id === thirdId));
      fixture.detectChanges();
      expect(row(thirdId).getAttribute('data-drop-state')).toBe('dragging');

      document.elementFromPoint = () => row(childId);
      component.onCategoryDragMoved({ pointerPosition: { x: 5, y: 5 } });
      fixture.detectChanges();
      expect(row(childId).getAttribute('data-drop-state')).toBe('drop-valid');
      expect(row(childId).textContent).toContain('Déposer ici');
      expect(hint()).toContain('Relâchez pour placer « Bijoux » dans « Chaussures »');

      document.elementFromPoint = () => row(rootId);
      component.onCategoryDragMoved({ pointerPosition: { x: 5, y: 50 } });
      fixture.detectChanges();
      expect(row(rootId).getAttribute('data-drop-state')).toBe('drop-invalid');
      expect(row(rootId).textContent).toContain('Impossible ici');
      expect(hint()).toContain("c'est déjà son parent");
      expect(row(childId).getAttribute('data-drop-state')).toBe('idle');

      component.onCategoryDragEnded();
      fixture.detectChanges();
      expect(row(rootId).getAttribute('data-drop-state')).not.toBe('drop-invalid');
    } finally {
      document.elementFromPoint = original;
    }
  });
  it.each([
    ['ArrowUp', siblingId, rootId, 0],
    ['ArrowDown', siblingId, rootId, 2],
    ['ArrowRight', siblingId, childId, 0],
    ['ArrowLeft', siblingId, rootId, 1],
  ])('moves with Alt+%s and announces the result', async (key, moved, parent, position) => {
    const fixture = TestBed.createComponent(CategoriesPageComponent);
    fixture.detectChanges();
    const response = treeWithSiblings();
    if (key === 'ArrowLeft') {
      const root = (response['roots'] as { children: { parent_id: string; children: unknown[] }[] }[])[0];
      const child = root.children.splice(1, 1)[0];
      child.parent_id = childId;
      root.children[0].children.push(child);
    }
    httpMock.expectOne((req) => req.url.endsWith('/categories/tree')).flush(response);
    await fixture.whenStable();
    fixture.detectChanges();
    const root = fixture.nativeElement as HTMLElement;
    if (key === 'ArrowLeft') {
      root.querySelector<HTMLButtonElement>('button[aria-label="Déplier Chaussures"]')!.click();
      fixture.detectChanges();
    }
    const row = root.querySelector<HTMLButtonElement>(`[data-category-id="${moved}"] [aria-keyshortcuts]`)!;
    row.dispatchEvent(new KeyboardEvent('keydown', { key, altKey: true, bubbles: true }));
    await Promise.resolve();
    await Promise.resolve();
    const request = httpMock.expectOne(`/api/admin/v1/categories/${moved}/move`);
    expect(request.request.body).toEqual({ store_id: storeId, new_parent_id: parent, new_position: position });
    request.flush({});
    await new Promise((resolve) => setTimeout(resolve, 0));
    httpMock.expectOne((req) => req.url.endsWith('/categories/tree')).flush(response);
    await fixture.whenStable();
    fixture.detectChanges();
    expect(root.querySelector('p.sr-only[aria-live="polite"]')?.textContent).toContain('déplacée');
  });

  it('confirms unsaved category draft on store switch, reverts on cancel, and switches immediately when clean', async () => {
    const storeBId = '0193c9d1-8f5a-7a32-9b1c-4d5e6f7a8b11';
    const rootBId = '0193c9d1-8f5a-7a32-9b1c-4d5e6f7a8b30';
    const storeA = {
      id: storeId,
      channel_id: '0193c9d1-8f5a-7a32-9b1c-4d5e6f7a8b09',
      code: 'default_fr',
      name: 'Boutique France',
      locale: 'fr-FR',
      is_default: true,
      is_active: true,
    };
    const storeB = {
      id: storeBId,
      channel_id: '0193c9d1-8f5a-7a32-9b1c-4d5e6f7a8b09',
      code: 'default_be',
      name: 'Boutique Belgique',
      locale: 'fr-BE',
      is_default: false,
      is_active: true,
    };
    const working = signal(storeA);
    let confirmCalls = 0;
    confirmAnswer = false;
    TestBed.resetTestingModule();
    await TestBed.configureTestingModule({
      imports: [CategoriesPageComponent],
      providers: [
        provideRouter([]),
        provideHttpClient(),
        provideHttpClientTesting(),
        {
          provide: ConfirmActionService,
          useValue: {
            confirm: async () => {
              confirmCalls += 1;
              return confirmAnswer;
            },
          },
        },
        {
          provide: AdminAuthService,
          useValue: {
            admin: signal({ role_code: 'admin' }).asReadonly(),
            canWriteCatalogSchema: () => true,
          },
        },
        {
          provide: AdminScopeService,
          useValue: {
            allStores: signal([storeA, storeB]).asReadonly(),
            workingStore: working.asReadonly(),
            selectWorkingStore: (id: string) => working.set(id === storeBId ? storeB : storeA),
          },
        },
      ],
    }).compileComponents();
    httpMock = TestBed.inject(HttpTestingController);

    const fixture = TestBed.createComponent(CategoriesPageComponent);
    fixture.detectChanges();
    httpMock.expectOne(`/api/admin/v1/categories/tree?store_id=${storeId}`).flush({
      store_id: storeId,
      root_category_id: rootId,
      roots: [
        {
          id: rootId,
          parent_id: null,
          ltree_path: '0193c9d18f5a7a329b1c4d5e6f7a8b20',
          depth: 0,
          position: 0,
          is_active: true,
          include_in_menu: true,
          is_store_root: true,
          name: 'Catalogue FR',
          slug: 'catalogue-fr',
          canonical_path: null,
          product_count: 0,
          children: [],
        },
      ],
    });
    await fixture.whenStable();
    fixture.detectChanges();

    // Dirty the category name, then switch to store B and cancel
    const nameInput = fixture.nativeElement.querySelector('#edit-cat-name') as HTMLInputElement;
    nameInput.value = 'Brouillon FR';
    nameInput.dispatchEvent(new Event('input'));
    fixture.detectChanges();

    working.set(storeB);
    fixture.detectChanges();
    await new Promise((resolve) => setTimeout(resolve, 0));
    fixture.detectChanges();

    expect(confirmCalls).toBe(1);
    expect(working().id).toBe(storeId);
    expect((fixture.nativeElement.querySelector('#edit-cat-name') as HTMLInputElement).value).toBe('Brouillon FR');
    httpMock.expectNone(`/api/admin/v1/categories/tree?store_id=${storeBId}`);

    // Now switch to store B and confirm
    confirmAnswer = true;
    working.set(storeB);
    fixture.detectChanges();
    await new Promise((resolve) => setTimeout(resolve, 0));
    httpMock.expectOne(`/api/admin/v1/categories/tree?store_id=${storeBId}`).flush({
      store_id: storeBId,
      root_category_id: rootBId,
      roots: [
        {
          id: rootBId,
          parent_id: null,
          ltree_path: '0193c9d18f5a7a329b1c4d5e6f7a8b30',
          depth: 0,
          position: 0,
          is_active: true,
          include_in_menu: true,
          is_store_root: true,
          name: 'Catalogue BE',
          slug: 'catalogue-be',
          canonical_path: null,
          product_count: 0,
          children: [],
        },
      ],
    });
    await fixture.whenStable();
    fixture.detectChanges();

    expect(confirmCalls).toBe(2);
    expect(working().id).toBe(storeBId);
    expect((fixture.nativeElement.querySelector('#edit-cat-name') as HTMLInputElement).value).toBe('Catalogue BE');

    // Switching back to store A with no unsaved edits must not ask for confirmation
    working.set(storeA);
    fixture.detectChanges();
    httpMock.expectOne(`/api/admin/v1/categories/tree?store_id=${storeId}`).flush({
      store_id: storeId,
      root_category_id: rootId,
      roots: [],
    });
    await fixture.whenStable();
    fixture.detectChanges();
    expect(confirmCalls).toBe(2);
  });

  it('saves the category image at once and keeps unsaved edits', async () => {
    const fixture = TestBed.createComponent(CategoriesPageComponent);
    fixture.detectChanges();
    const node = (id: string, name: string, children: unknown[], image: unknown = null) => ({
      id, parent_id: id === rootId ? null : rootId, ltree_path: id, depth: 0, position: 0, is_active: true,
      include_in_menu: true, is_store_root: id === rootId, name, slug: name.toLowerCase(), canonical_path: null,
      product_count: 0, image, children,
    });
    httpMock.expectOne(`/api/admin/v1/categories/tree?store_id=${storeId}`).flush({
      store_id: storeId, root_category_id: rootId,
      roots: [node(rootId, 'Catalogue', [node(childId, 'Chaussures', [])])],
    });
    await fixture.whenStable();
    fixture.detectChanges();
    const el = fixture.nativeElement as HTMLElement;
    [...el.querySelectorAll('button')].find((b) => b.textContent?.trim() === 'Chaussures')!.click();
    await fixture.whenStable();
    fixture.detectChanges();
    const name = el.querySelector<HTMLInputElement>('#edit-cat-name')!;
    name.value = 'Souliers';
    name.dispatchEvent(new Event('input'));

    const picker = el.querySelector<HTMLInputElement>('gelyan-admin-image-field input[type=file]')!;
    const file = new File(['x'], 'a.png', { type: 'image/png' });
    Object.defineProperty(picker, 'files', { value: [file] });
    picker.dispatchEvent(new Event('change'));
    const upload = httpMock.expectOne(`/api/admin/v1/categories/${childId}/image`);
    expect(upload.request.method).toBe('PUT');
    expect((upload.request.body as FormData).get('file')).toBeInstanceOf(File);
    upload.flush({ url: '/media/categories/a.webp', width: 800, height: 1000, variants: [] });
    await fixture.whenStable();
    fixture.detectChanges();
    expect(el.querySelector('gelyan-admin-image-field img')?.getAttribute('src')).toContain('/media/categories/a.webp');
    expect(name.value).toBe('Souliers');
    expect(fixture.componentInstance.unsavedChangesCount()).toBe(1);
  });

  it('names the category whose image failed when another one is open', async () => {
    const fixture = TestBed.createComponent(CategoriesPageComponent);
    fixture.detectChanges();
    const otherId = '00000000-0000-7000-8000-0000000000ff';
    const node = (id: string, name: string, children: unknown[]) => ({
      id, parent_id: id === rootId ? null : rootId, ltree_path: id, depth: 0, position: 0, is_active: true,
      include_in_menu: true, is_store_root: id === rootId, name, slug: name.toLowerCase(), canonical_path: null,
      product_count: 0, image: null, children,
    });
    httpMock.expectOne(`/api/admin/v1/categories/tree?store_id=${storeId}`).flush({
      store_id: storeId, root_category_id: rootId,
      roots: [node(rootId, 'Catalogue', [node(childId, 'Chaussures', []), node(otherId, 'Bonnets', [])])],
    });
    const el = fixture.nativeElement as HTMLElement;
    const settle = async () => {
      await fixture.whenStable();
      fixture.detectChanges();
    };
    const open = async (name: string) => {
      [...el.querySelectorAll('button')].find((b) => b.textContent?.trim() === name)!.click();
      await settle();
    };
    await settle();
    await open('Chaussures');
    const picker = el.querySelector<HTMLInputElement>('gelyan-admin-image-field input[type=file]')!;
    Object.defineProperty(picker, 'files', { value: [new File(['x'], 'a.png', { type: 'image/png' })] });
    picker.dispatchEvent(new Event('change'));
    const upload = httpMock.expectOne(`/api/admin/v1/categories/${childId}/image`);
    await open('Bonnets');
    upload.flush({ type: 'urn:gelyan:error:internal_error', status: 500 }, { status: 500, statusText: 'Error' });
    await settle();
    expect(el.querySelector('gelyan-admin-image-field [role=alert], gelyan-admin-image-field mat-error')).toBeNull();
    expect(document.body.textContent).toContain('« Chaussures » :');
  });
});
