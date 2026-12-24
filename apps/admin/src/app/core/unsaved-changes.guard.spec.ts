import { TestBed } from '@angular/core/testing';
import type { ActivatedRouteSnapshot, Route, RouterStateSnapshot } from '@angular/router';

import { routes } from '../app.routes';

import { ConfirmActionService } from './confirm-action.service';
import { type HasUnsavedChanges, unsavedChangesGuard } from './unsaved-changes.guard';

describe('unsavedChangesGuard (README §2.5)', () => {
  let confirm: ReturnType<typeof vi.fn>;

  beforeEach(() => {
    confirm = vi.fn();
    TestBed.configureTestingModule({
      providers: [{ provide: ConfirmActionService, useValue: { confirm } }],
    });
  });

  function run(count: number): Promise<unknown> {
    const component: HasUnsavedChanges = { unsavedChangesCount: () => count };
    return TestBed.runInInjectionContext(
      () =>
        unsavedChangesGuard(
          component,
          {} as ActivatedRouteSnapshot,
          {} as RouterStateSnapshot,
          {} as RouterStateSnapshot,
        ) as Promise<unknown>,
    );
  }

  it('lets the navigation through without asking when nothing is pending', async () => {
    await expect(run(0)).resolves.toBe(true);
    expect(confirm).not.toHaveBeenCalled();
  });

  it('asks with the verbatim copy and follows the answer', async () => {
    confirm.mockResolvedValueOnce(false);
    await expect(run(3)).resolves.toBe(false);
    expect(confirm).toHaveBeenCalledWith({
      title: 'Quitter sans enregistrer ?',
      message: 'Vos 3 modifications seront perdues.',
      confirmLabel: 'Quitter sans enregistrer',
      cancelLabel: 'Rester sur la page',
      destructive: true,
    });
    confirm.mockResolvedValueOnce(true);
    await expect(run(1)).resolves.toBe(true);
    expect(confirm.mock.calls[1][0].message).toBe('Votre modification sera perdue.');
  });
  it('lets a route without a component through (direct URL entry)', async () => {
    const result = TestBed.runInInjectionContext(() =>
      unsavedChangesGuard(
        null as unknown as HasUnsavedChanges,
        {} as ActivatedRouteSnapshot,
        {} as RouterStateSnapshot,
        {} as RouterStateSnapshot,
      ),
    );
    await expect(result).resolves.toBe(true);
    expect(confirm).not.toHaveBeenCalled();
  });

  /** Every page with a save bar (README §6.5, §6.6, §6.8, §6.9) is guarded, and only those. */
  it('is wired on every editable page and each of them counts its unsaved changes', async () => {
    const guarded = routes.filter((route: Route) => route.canDeactivate?.includes(unsavedChangesGuard));
    expect(guarded.map((route) => route.path).sort()).toEqual([
      'categories',
      'content/home',
      'marketing/sales-rules/:id',
      'marketing/sales-rules/new',
      'products/:id',
      'products/:id/variants/wizard',
      'products/new',
      'settings/extensions',
      'settings/mail',
      'settings/payments',
      'settings/search',
      'settings/shipping',
      'settings/stores',
      'settings/tax',
    ]);
    for (const route of guarded) {
      const component = (await route.loadComponent!()) as { prototype: Partial<HasUnsavedChanges> };
      expect(typeof component.prototype.unsavedChangesCount, route.path).toBe('function');
    }
    for (const route of routes.filter((r) => r.loadComponent && !guarded.includes(r))) {
      const component = (await route.loadComponent!()) as { prototype: Partial<HasUnsavedChanges> };
      expect(component.prototype.unsavedChangesCount, route.path).toBeUndefined();
    }
  });
});
