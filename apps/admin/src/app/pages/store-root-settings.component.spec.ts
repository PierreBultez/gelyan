import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { signal } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { MatSnackBar } from '@angular/material/snack-bar';
import { type AdminScopeStoreDto } from '@gelyan/sdk-angular';

import { AdminAuthService } from '../core/admin-auth.service';
import { AdminScopeService } from '../core/admin-scope.service';
import { ConfirmActionService } from '../core/confirm-action.service';
import { StoreRootSettingsComponent } from './store-root-settings.component';

const STORE: AdminScopeStoreDto = {
  id: 'store-fr',
  code: 'fr',
  name: 'Boutique France',
  channel_id: 'ch-1',
  locale: 'fr-FR',
  base_url: 'http://127.0.0.1:4200',
  is_active: true,
  is_default: true,
  root_category_id: 'root-a',
};

const TREE = {
  roots: [
    { id: 'root-a', name: 'Catalogue', children: [{ id: 'cat-1', name: 'Vêtements', children: [] }] },
    { id: 'root-b', name: 'Outlet', children: [] },
  ],
};

describe('StoreRootSettingsComponent (README §6.9 Boutiques & canaux)', () => {
  let http: HttpTestingController;
  let confirm: ReturnType<typeof vi.fn>;
  let loadScopes: ReturnType<typeof vi.fn>;
  let snack: ReturnType<typeof vi.fn>;

  async function render(canWrite = true) {
    confirm = vi.fn(async () => true);
    loadScopes = vi.fn(async () => undefined);
    snack = vi.fn();
    await TestBed.configureTestingModule({
      imports: [StoreRootSettingsComponent],
      providers: [
        provideHttpClient(),
        provideHttpClientTesting(),
        { provide: AdminAuthService, useValue: { canWriteConfig: signal(canWrite) } },
        { provide: AdminScopeService, useValue: { loadScopes } },
        { provide: ConfirmActionService, useValue: { confirm } },
        { provide: MatSnackBar, useValue: { open: snack } },
      ],
    }).compileComponents();
    http = TestBed.inject(HttpTestingController);
    const fixture = TestBed.createComponent(StoreRootSettingsComponent);
    fixture.componentRef.setInput('store', STORE);
    fixture.detectChanges();
    const tree = http.expectOne((req) => req.url === '/api/admin/v1/categories/tree');
    expect(tree.request.params.get('store_id')).toBe('store-fr');
    expect(tree.request.params.get('include_all')).toBe('true');
    tree.flush(TREE);
    await fixture.whenStable();
    fixture.detectChanges();
    const host = fixture.nativeElement as HTMLElement;
    const select = host.querySelector('select') as HTMLSelectElement;
    const choose = async (value: string) => {
      select.value = value;
      select.dispatchEvent(new Event('input'));
      select.dispatchEvent(new Event('change'));
      fixture.detectChanges();
      await fixture.whenStable();
    };
    return { fixture, host, select, choose };
  }

  afterEach(() => http.verify());

  it('lists every branch with its full path and preselects the current root', async () => {
    const { host, select } = await render();
    expect(host.querySelector('h4')?.textContent).toContain('Catégorie racine');
    expect(host.textContent).toContain('Boutique France');
    const labels = Array.from(select.options).map((o) => o.textContent?.trim());
    expect(labels).toEqual(['Choisissez une catégorie', 'Catalogue', 'Catalogue / Vêtements', 'Outlet']);
    expect(select.value).toBe('root-a');
    const save = host.querySelector('button[type="submit"]') as HTMLButtonElement;
    expect(save.textContent).toContain('Enregistrer la racine');
    expect(save.disabled).toBe(true);
  });

  it('confirms, saves the new root, reloads the scopes and reports unsaved changes until then', async () => {
    const { fixture, host, choose } = await render();
    await choose('root-b');
    expect(fixture.componentInstance.unsavedChanges()).toBe(true);
    const save = host.querySelector('button[type="submit"]') as HTMLButtonElement;
    expect(save.disabled).toBe(false);
    host.querySelector('form')!.dispatchEvent(new Event('submit', { cancelable: true }));
    await vi.waitFor(() => expect(confirm).toHaveBeenCalled());
    expect(confirm.mock.calls[0][0].title).toBe('Définir « Outlet » comme racine ?');
    const put = await vi.waitFor(() => http.expectOne('/api/admin/v1/stores/store-fr/root-category'));
    expect(put.request.method).toBe('PUT');
    expect(put.request.body).toEqual({ root_category_id: 'root-b' });
    put.flush(null);
    await vi.waitFor(() => expect(snack).toHaveBeenCalledWith('Catégorie racine enregistrée.', undefined, { duration: 4500 }));
    expect(loadScopes).toHaveBeenCalledWith(true);
  });

  it('sends nothing when the confirmation is declined and shows an alert when the save fails', async () => {
    const { fixture, host, choose } = await render();
    await choose('cat-1');
    confirm.mockResolvedValueOnce(false);
    host.querySelector('form')!.dispatchEvent(new Event('submit', { cancelable: true }));
    await vi.waitFor(() => expect(confirm).toHaveBeenCalledTimes(1));
    http.expectNone('/api/admin/v1/stores/store-fr/root-category');

    host.querySelector('form')!.dispatchEvent(new Event('submit', { cancelable: true }));
    const put = await vi.waitFor(() => http.expectOne('/api/admin/v1/stores/store-fr/root-category'));
    put.flush({ detail: 'conflict' }, { status: 409, statusText: 'Conflict' });
    await vi.waitFor(() => {
      fixture.detectChanges();
      expect(host.querySelector('[role="alert"]')?.textContent).toContain(
        'Impossible d’enregistrer la catégorie racine.',
      );
    });
    expect(loadScopes).not.toHaveBeenCalled();
  });

  it('is read-only for an operator and never counts as unsaved', async () => {
    const { fixture, host, select } = await render(false);
    expect(host.textContent).toContain('Votre rôle permet uniquement de consulter ce réglage.');
    expect(select.disabled).toBe(true);
    expect(host.querySelector('button[type="submit"]')).toBeNull();
    expect(fixture.componentInstance.unsavedChanges()).toBe(false);
  });
});
