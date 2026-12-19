import { computed, inject, Service, signal } from '@angular/core';
import { Router } from '@angular/router';
import {
  type AdminAuthResponseDto,
  type AdminUserDto,
  GelyanAPIService,
} from '@gelyan/sdk-angular';
import { firstValueFrom } from 'rxjs';

@Service()
export class AdminAuthService {
  private readonly api = inject(GelyanAPIService);
  private readonly router = inject(Router);

  private readonly _admin = signal<AdminUserDto | null>(null);
  private readonly _sessionExpiresAt = signal<string | null>(null);
  private readonly _initialized = signal(false);
  private inFlightSessionCheck: Promise<boolean> | null = null;

  readonly admin = this._admin.asReadonly();
  readonly sessionExpiresAt = this._sessionExpiresAt.asReadonly();
  readonly initialized = this._initialized.asReadonly();
  readonly isAuthenticated = computed(() => this._admin() !== null);
  /** Option A: `super_admin` and `admin` may mutate catalog schema (attributes, attribute sets, store root category). */
  readonly canWriteCatalogSchema = computed(() => {
    const role = this._admin()?.role_code;
    return role === 'super_admin' || role === 'admin';
  });
  /** `super_admin` and `admin` may change tax/module configuration (`CONFIG_WRITE_ROLES`). */
  readonly canWriteConfig = computed(() => {
    const role = this._admin()?.role_code;
    return role === 'super_admin' || role === 'admin';
  });
  /** `super_admin` and `admin` may confirm received bank transfers and manage payment refunds (`PAYMENT_WRITE_ROLES`). */
  readonly canWritePayments = computed(() => {
    const role = this._admin()?.role_code;
    return role === 'super_admin' || role === 'admin';
  });

  /** `super_admin` and `admin` may read and retry the e-mail queue (`MAIL_QUEUE_ROLES`). */
  readonly canManageMailQueue = computed(() => {
    const role = this._admin()?.role_code;
    return role === 'super_admin' || role === 'admin';
  });

  /** « Contenu CMS » permission (`CMS_CONTENT_ROLES`): `super_admin` and `admin`. */
  readonly canManageCms = computed(() => {
    const role = this._admin()?.role_code;
    return role === 'super_admin' || role === 'admin';
  });

  /** Roles authorized for Marketing › Cart price rules (`MARKETING_RULES_ROLES`). */
  readonly canManageMarketingRules = computed(() => {
    const role = this._admin()?.role_code;
    return role === 'super_admin' || role === 'admin';
  });

  /** « Catalogue — import » permission (`CATALOG_IMPORT_ROLES`): `super_admin` and `admin`. */
  readonly canImportCatalog = computed(() => {
    const role = this._admin()?.role_code;
    return role === 'super_admin' || role === 'admin';
  });

  /**
   * « Expéditions — étiquettes » permission (`SHIPMENT_LABEL_ROLES`): `super_admin` and `admin`
   * may generate, retry, void and download carrier labels.
   */
  readonly canManageShipmentLabels = computed(() => {
    const role = this._admin()?.role_code;
    return role === 'super_admin' || role === 'admin';
  });

  /**
   * Verify whether the browser already holds a valid `HttpOnly` Admin session cookie.
   * Deduplicates concurrent route-guard invocations.
   */
  async ensureSession(): Promise<boolean> {
    if (this._initialized()) {
      return this.isAuthenticated();
    }
    if (this.inFlightSessionCheck) {
      return this.inFlightSessionCheck;
    }

    this.inFlightSessionCheck = (async () => {
      try {
        const res = await firstValueFrom(this.api.getAdminMe());
        this.applySession(res);
        return true;
      } catch {
        this._admin.set(null);
        this._sessionExpiresAt.set(null);
        return false;
      } finally {
        this._initialized.set(true);
        this.inFlightSessionCheck = null;
      }
    })();

    return this.inFlightSessionCheck;
  }

  /** Authenticate with case-insensitive email and password, establishing the `HttpOnly` cookie. */
  async login(email: string, password: string): Promise<AdminAuthResponseDto> {
    const res = await firstValueFrom(this.api.loginAdmin({ email, password }));
    this.applySession(res);
    this._initialized.set(true);
    return res;
  }

  /** Revoke the active PostgreSQL session and redirect to `/login`. */
  async logout(): Promise<void> {
    try {
      await firstValueFrom(this.api.logoutAdmin());
    } catch {
      // Clear local state even if the session was already revoked/expired server-side.
    } finally {
      this.clearSession();
      await this.router.navigate(['/login']);
    }
  }

  clearSession(): void {
    this._admin.set(null);
    this._sessionExpiresAt.set(null);
    this._initialized.set(true);
  }

  private applySession(res: AdminAuthResponseDto): void {
    this._admin.set(res.admin);
    this._sessionExpiresAt.set(res.session_expires_at);
  }
}
