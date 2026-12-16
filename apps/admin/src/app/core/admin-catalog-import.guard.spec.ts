import { signal } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { type ActivatedRouteSnapshot, Router, type RouterStateSnapshot, UrlTree, provideRouter } from '@angular/router';

import { adminCatalogImportGuard } from './admin-auth.guard';
import { AdminAuthService } from './admin-auth.service';

describe('adminCatalogImportGuard (review R14)', () => {
  async function run(authenticated: boolean, canImport: boolean) {
    TestBed.configureTestingModule({
      providers: [
        provideRouter([]),
        {
          provide: AdminAuthService,
          useValue: { ensureSession: async () => authenticated, canImportCatalog: signal(canImport) },
        },
      ],
    });
    const result = await TestBed.runInInjectionContext(() =>
      adminCatalogImportGuard({} as ActivatedRouteSnapshot, {} as RouterStateSnapshot),
    );
    const router = TestBed.inject(Router);
    return result instanceof UrlTree ? router.serializeUrl(result) : result;
  }

  it('lets super_admin and admin in', async () => {
    expect(await run(true, true)).toBe(true);
  });

  it('sends other roles back to the product list', async () => {
    expect(await run(true, false)).toBe('/products');
  });

  it('sends signed-out sessions to the login page', async () => {
    expect(await run(false, true)).toBe('/login');
  });
});
