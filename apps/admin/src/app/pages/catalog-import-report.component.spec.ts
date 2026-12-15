import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { TestBed } from '@angular/core/testing';

import { CatalogImportReportComponent } from './catalog-import-report.component';

const URL = '/api/admin/v1/catalog-imports/imp-1/report';

describe('CatalogImportReportComponent', () => {
  it('never lets a late response overwrite the current filter (CI race)', async () => {
    TestBed.configureTestingModule({
      imports: [CatalogImportReportComponent],
      providers: [provideHttpClient(), provideHttpClientTesting()],
    });
    const http = TestBed.inject(HttpTestingController);
    const fixture = TestBed.createComponent(CatalogImportReportComponent);
    fixture.componentRef.setInput('importId', 'imp-1');
    fixture.detectChanges();
    await fixture.whenStable();
    const all = http.expectOne((r) => r.url === URL && !r.params.has('severity'));

    const host = fixture.nativeElement as HTMLElement;
    const button = Array.from(host.querySelectorAll('button')).find((b) => b.textContent?.includes('Avertissements'));
    button!.click();
    fixture.detectChanges();
    await fixture.whenStable();
    const warnings = http.expectOne((r) => r.url === URL && r.params.get('severity') === 'warning');

    warnings.flush({
      total: 1,
      items: [{ line: 5, sku: 'KP-C', column: 'base_image', severity: 'warning', code: 'image_not_found', message: 'Image absente du ZIP.', count: 1 }],
    });
    await fixture.whenStable();
    all.flush({
      total: 1,
      items: [{ line: 5, sku: 'KP-C', column: 'description', severity: 'info', code: 'description_sanitized', message: 'Balises retirées.', count: 1 }],
    });
    await fixture.whenStable();
    fixture.detectChanges();

    const text = host.querySelector('tbody')?.textContent ?? '';
    expect(text).toContain('Image absente du ZIP.');
    expect(text).not.toContain('Balises retirées.');
    http.verify();
  });

  it('shows no rows of the previous filter when the new one fails (P14D-053)', async () => {
    TestBed.configureTestingModule({
      imports: [CatalogImportReportComponent],
      providers: [provideHttpClient(), provideHttpClientTesting()],
    });
    const http = TestBed.inject(HttpTestingController);
    const fixture = TestBed.createComponent(CatalogImportReportComponent);
    fixture.componentRef.setInput('importId', 'imp-1');
    fixture.detectChanges();
    await fixture.whenStable();
    http.expectOne((r) => r.url === URL && !r.params.has('severity')).flush({
      total: 1,
      items: [{ line: 5, sku: 'KP-C', column: 'description', severity: 'info', code: 'description_sanitized', message: 'Balises retirées.', count: 1 }],
    });
    await fixture.whenStable();
    fixture.detectChanges();
    const host = fixture.nativeElement as HTMLElement;
    expect(host.textContent).toContain('Balises retirées.');

    Array.from(host.querySelectorAll('button')).find((b) => b.textContent?.includes('Erreurs'))!.click();
    fixture.detectChanges();
    // Hidden as soon as the filter changes, before the answer.
    expect(host.textContent).not.toContain('Balises retirées.');
    await fixture.whenStable();
    http
      .expectOne((r) => r.url === URL && r.params.get('severity') === 'error')
      .flush({ type: 'urn:gelyan:error:internal', title: 'x', status: 500 }, { status: 500, statusText: 'Error' });
    await fixture.whenStable();
    fixture.detectChanges();
    expect(host.textContent).not.toContain('Balises retirées.');
    expect(host.textContent).not.toContain('Aucune ligne pour ce filtre.');
    expect(host.querySelector('gelyan-admin-alert')).toBeTruthy();
    http.verify();
  });
});
