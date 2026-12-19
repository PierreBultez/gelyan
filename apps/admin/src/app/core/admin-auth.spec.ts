import { HttpClient, provideHttpClient, withInterceptors } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { TestBed } from '@angular/core/testing';
import { provideRouter, Router, UrlTree } from '@angular/router';
import { firstValueFrom } from 'rxjs';

import { LoginPageComponent } from '../pages/login-page.component';
import { adminAuthGuard } from './admin-auth.guard';
import { AdminAuthService } from './admin-auth.service';
import {
  adminHttpInterceptor,
  GELYAN_ADMIN_CLIENT_ID,
  GELYAN_CSRF_HEADER,
} from './admin-http.interceptor';

describe('Admin authentication, CSRF interceptor, and route guard', () => {
  let http: HttpClient;
  let httpMock: HttpTestingController;
  let router: Router;
  let auth: AdminAuthService;

  beforeEach(async () => {
    await TestBed.configureTestingModule({
      imports: [LoginPageComponent],
      providers: [
        provideRouter([
          { path: 'login', component: LoginPageComponent },
          { path: 'orders', component: LoginPageComponent },
        ]),
        provideHttpClient(withInterceptors([adminHttpInterceptor])),
        provideHttpClientTesting(),
      ],
    }).compileComponents();

    http = TestBed.inject(HttpClient);
    httpMock = TestBed.inject(HttpTestingController);
    router = TestBed.inject(Router);
    auth = TestBed.inject(AdminAuthService);
  });

  afterEach(() => {
    httpMock.verify();
  });

  it('adds X-Gelyan-Client and withCredentials to /api/admin/* requests only', async () => {
    const adminPromise = firstValueFrom(http.post('/api/admin/v1/orders/123/cancel', {}));
    const adminReq = httpMock.expectOne('/api/admin/v1/orders/123/cancel');
    expect(adminReq.request.withCredentials).toBe(true);
    expect(adminReq.request.headers.get(GELYAN_CSRF_HEADER)).toBe(GELYAN_ADMIN_CLIENT_ID);
    adminReq.flush({});
    await adminPromise;

    const storePromise = firstValueFrom(http.get('/api/store/v1/bootstrap'));
    const storeReq = httpMock.expectOne('/api/store/v1/bootstrap');
    expect(storeReq.request.withCredentials).toBe(false);
    expect(storeReq.request.headers.has(GELYAN_CSRF_HEADER)).toBe(false);
    storeReq.flush({});
    await storePromise;
  });

  it('redirects to /login when adminAuthGuard sees 401 from /auth/me, and allows once logged in', async () => {
    const guardResultPromise = TestBed.runInInjectionContext(() =>
      adminAuthGuard({} as never, {} as never),
    );
    const meReq = httpMock.expectOne('/api/admin/v1/auth/me');
    meReq.flush({ status: 401 }, { status: 401, statusText: 'Unauthorized' });

    const guardResult = await guardResultPromise;
    expect(guardResult instanceof UrlTree).toBe(true);
    expect(router.serializeUrl(guardResult as UrlTree)).toBe('/login');

    // Now log in via LoginPageComponent Signal Form
    const fixture = TestBed.createComponent(LoginPageComponent);
    fixture.detectChanges();

    const emailInput = fixture.nativeElement.querySelector('#admin-email') as HTMLInputElement;
    const pwInput = fixture.nativeElement.querySelector('#admin-password') as HTMLInputElement;
    emailInput.value = 'admin@gelyan.test';
    emailInput.dispatchEvent(new Event('input'));
    pwInput.value = 'StrongPassword!2026';
    pwInput.dispatchEvent(new Event('input'));
    fixture.detectChanges();

    const formEl = fixture.nativeElement.querySelector('form') as HTMLFormElement;
    formEl.dispatchEvent(new Event('submit'));
    fixture.detectChanges();

    const loginReq = httpMock.expectOne('/api/admin/v1/auth/login');
    expect(loginReq.request.headers.get(GELYAN_CSRF_HEADER)).toBe(GELYAN_ADMIN_CLIENT_ID);
    expect(loginReq.request.withCredentials).toBe(true);
    loginReq.flush({
      admin: {
        id: '0193c9d1-8f5a-7a32-9b1c-4d5e6f7a8b01',
        email: 'admin@gelyan.test',
        first_name: 'Ada',
        last_name: 'Lovelace',
        role_code: 'super_admin',
        is_active: true,
        created_at: '2026-06-01T10:00:00Z',
      },
      session_expires_at: '2026-06-01T22:00:00Z',
    });

    // Wait one microtask for `await this.auth.login(...)` to proceed to `loadScopes(true)`
    await Promise.resolve();
    await Promise.resolve();
    httpMock.expectOne('/api/admin/v1/scopes').flush({ channels: [] });

    await fixture.whenStable();
    expect(auth.isAuthenticated()).toBe(true);

    const allowed = await TestBed.runInInjectionContext(() =>
      adminAuthGuard({} as never, {} as never),
    );
    expect(allowed).toBe(true);
  });

  it('grants shipment label management to super_admin and admin only', async () => {
    expect(auth.canManageShipmentLabels()).toBe(false);
    const cases: readonly [string, boolean][] = [
      ['super_admin', true],
      ['admin', true],
      ['operator', false],
      ['catalog_manager', false],
    ];
    for (const [roleCode, expected] of cases) {
      const pending = auth.login('admin@gelyan.test', 'StrongPassword!2026');
      const request = httpMock.expectOne('/api/admin/v1/auth/login');
      request.flush({
        admin: {
          id: '0193c9d1-8f5a-7a32-9b1c-4d5e6f7a8b01',
          email: 'admin@gelyan.test',
          first_name: 'Ada',
          last_name: 'Lovelace',
          role_code: roleCode,
          is_active: true,
          created_at: '2026-06-01T10:00:00Z',
        },
        session_expires_at: '2026-06-01T22:00:00Z',
      });
      await pending;
      expect(auth.isAuthenticated()).toBe(true);
      expect(auth.canManageShipmentLabels(), roleCode).toBe(expected);
      // Label management shares the shipping/payment write role set (`super_admin`, `admin`).
      expect(auth.canWritePayments(), roleCode).toBe(expected);
      expect(auth.canWriteConfig(), roleCode).toBe(expected);
    }
    auth.clearSession();
    expect(auth.canManageShipmentLabels()).toBe(false);
  });
});
