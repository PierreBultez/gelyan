import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { signal } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { MatDialog } from '@angular/material/dialog';
import { of } from 'rxjs';
import { vi } from 'vitest';

import { AdminAuthService } from '../core/admin-auth.service';
import { TaxesPageComponent } from './taxes-page.component';

function fakeAuth(role: string) {
  const privileged = role === 'super_admin' || role === 'admin';
  return {
    admin: signal({ role_code: role }),
    canWriteConfig: signal(privileged),
    canWritePayments: signal(privileged),
    canWriteCatalogSchema: signal(privileged),
  };
}

async function flushMicrotasks(): Promise<void> {
  for (let i = 0; i < 6; i++) {
    await Promise.resolve();
  }
}

describe('TaxesPageComponent', () => {
  let httpMock: HttpTestingController;
  let dialogOpenSpy: ReturnType<typeof vi.fn>;

  async function setup(role = 'admin'): Promise<void> {
    dialogOpenSpy = vi.fn(() => ({ afterClosed: () => of({ confirmed: false, value: '' }) }));
    await TestBed.configureTestingModule({
      imports: [TaxesPageComponent],
      providers: [
        provideHttpClient(),
        provideHttpClientTesting(),
        { provide: AdminAuthService, useValue: fakeAuth(role) },
      ],
    })
      .overrideProvider(MatDialog, { useValue: { open: dialogOpenSpy } })
      .compileComponents();
    httpMock = TestBed.inject(HttpTestingController);
  }

  afterEach(() => {
    httpMock.verify();
  });

  it('displays EU OSS €10k threshold alert and toggles Art. 293 B regime', async () => {
    await setup();
    const fixture = TestBed.createComponent(TaxesPageComponent);
    fixture.detectChanges();

    httpMock.expectOne('/api/admin/v1/tax/oss-status').flush({
      items: [
        {
          legal_entity_id: 'le-1',
          legal_entity_code: 'DEFAULT',
          legal_entity_name: 'Maison Kopang SAS',
          origin_country: 'FR',
          timezone: 'Europe/Paris',
          is_vat_exempt: false,
          vat_exemption_mention: null,
          current_year: 2026,
          previous_year: 2025,
          current_year_total_eur: { amount: '8500.00', currency: 'EUR' },
          current_year_total_display: '8\u202F500,00\u202F€',
          previous_year_total_eur: { amount: '0.00', currency: 'EUR' },
          previous_year_total_display: '0,00\u202F€',
          threshold_eur: { amount: '10000.00', currency: 'EUR' },
          threshold_display: '10\u202F000,00\u202F€',
          percent_of_threshold: '85.00',
          qualifying_orders_current_year: 14,
          qualifying_orders_previous_year: 0,
          oss_opted_in: false,
          oss_active: false,
          alert_level: 'warning80',
        },
      ],
    });
    httpMock.expectOne('/api/admin/v1/tax-rules').flush({ items: [] });
    httpMock.expectOne('/api/admin/v1/tax-classes').flush({
      items: [
        {
          id: 'tc-prod',
          code: 'product_standard',
          name: 'Standard',
          class_type: 'product',
          vat_category_code: 'S',
        },
        {
          id: 'tc-cust',
          code: 'customer_retail',
          name: 'Retail',
          class_type: 'customer',
          vat_category_code: 'S',
        },
      ],
    });

    await fixture.whenStable();
    fixture.detectChanges();

    const text = fixture.nativeElement.textContent as string;
    expect(text).toContain('Maison Kopang SAS');
    expect(text).toContain('Alerte seuil OSS UE (≥ 80 %)');

    const toggleBtn = Array.from(
      fixture.nativeElement.querySelectorAll('button') as NodeListOf<HTMLButtonElement>,
    ).find((b) => b.textContent?.includes('Activer franchise art. 293 B'));
    expect(toggleBtn).toBeDefined();
    expect(text).toContain('85,00 %');

    // Dismissed confirmation -> no PATCH.
    toggleBtn?.click();
    await fixture.whenStable();
    httpMock.expectNone('/api/admin/v1/legal-entities/le-1/tax-regime');

    dialogOpenSpy.mockReturnValueOnce({
      afterClosed: () =>
        of({ confirmed: true, value: 'TVA non applicable, art. 293 B du CGI' }),
    });
    toggleBtn?.click();
    await flushMicrotasks();

    const patchReq = httpMock.expectOne('/api/admin/v1/legal-entities/le-1/tax-regime');
    expect(patchReq.request.method).toBe('PATCH');
    expect(patchReq.request.body).toEqual({
      is_vat_exempt: true,
      vat_exemption_mention: 'TVA non applicable, art. 293 B du CGI',
    });
    patchReq.flush({
      legal_entity_id: 'le-1',
      is_vat_exempt: true,
      vat_exemption_mention: 'TVA non applicable, art. 293 B du CGI',
    });

    await Promise.resolve();
    fixture.detectChanges();
    httpMock.expectOne('/api/admin/v1/tax/oss-status').flush({ items: [] });
  });

  it('renders tax configuration read-only for the operator role', async () => {
    await setup('operator');
    const fixture = TestBed.createComponent(TaxesPageComponent);
    fixture.detectChanges();
    httpMock.expectOne('/api/admin/v1/tax/oss-status').flush({ items: [] });
    httpMock.expectOne('/api/admin/v1/tax-rules').flush({ items: [] });
    httpMock.expectOne('/api/admin/v1/tax-classes').flush({ items: [] });
    await fixture.whenStable();
    fixture.detectChanges();

    expect(fixture.nativeElement.textContent).toContain('Lecture seule');
    const createBtn = Array.from(
      fixture.nativeElement.querySelectorAll('button') as NodeListOf<HTMLButtonElement>,
    ).find((b) => b.textContent?.includes('Créer la règle de TVA'));
    expect(createBtn?.disabled).toBe(true);
  });
});
