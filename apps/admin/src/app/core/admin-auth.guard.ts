import { inject } from '@angular/core';
import { type CanActivateFn, Router } from '@angular/router';

import { AdminAuthService } from './admin-auth.service';

/** Protects authenticated Admin routes, redirecting unauthenticated sessions to `/login`. */
export const adminAuthGuard: CanActivateFn = async () => {
  const auth = inject(AdminAuthService);
  const router = inject(Router);
  const authenticated = await auth.ensureSession();
  return authenticated ? true : router.createUrlTree(['/login']);
};

/** Prevents already-authenticated Admins from staying on `/login`. */
export const adminGuestGuard: CanActivateFn = async () => {
  const auth = inject(AdminAuthService);
  const router = inject(Router);
  const authenticated = await auth.ensureSession();
  return authenticated ? router.createUrlTree(['/orders']) : true;
};

/** The CSV import page (P1.4d) is for `super_admin` and `admin` only: other roles go back to
 * the product list instead of meeting a page of refusals. */
export const adminCatalogImportGuard: CanActivateFn = async () => {
  const auth = inject(AdminAuthService);
  const router = inject(Router);
  if (!(await auth.ensureSession())) {
    return router.createUrlTree(['/login']);
  }
  return auth.canImportCatalog() ? true : router.createUrlTree(['/products']);
};
