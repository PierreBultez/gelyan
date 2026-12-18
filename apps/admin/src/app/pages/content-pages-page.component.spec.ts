import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { signal } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import type { CmsPageSummaryDto } from '@gelyan/sdk-angular';

import { AdminAuthService } from '../core/admin-auth.service';
import { AdminScopeService } from '../core/admin-scope.service';
import { ContentPagesPageComponent } from './content-pages-page.component';

const STORE = {
  id: 'store-1', channel_id: 'ch-1', root_category_id: null, code: 'default', name: 'Boutique',
  locale: 'fr-FR', base_url: 'https://shop.example', is_default: true, is_active: true,
};

const PAGES: CmsPageSummaryDto[] = [
  {
    id: 'page-legal', store_id: 'store-1', page_key: 'legal_notice', is_system: true,
    is_terms_page: false, status: 'published', current_version_id: 'v-legal', noindex: false,
    slug: 'legal/mentions-legales', display_title: 'Mentions légales', display_version_number: 1,
    current_published_at: '2026-12-18T10:00:00Z', last_modified_at: '2026-12-18T10:00:00Z',
    last_author_name: 'Léa Martin',
  },
  {
    id: 'page-terms', store_id: 'store-1', page_key: 'terms_of_sale', is_system: true,
    is_terms_page: true, status: 'draft', current_version_id: null, noindex: false,
    slug: 'legal/cgv', display_title: 'Conditions générales de vente', display_version_number: null,
    last_modified_at: '2026-12-18T09:00:00Z',
  },
  {
    id: 'page-free', store_id: 'store-1', page_key: null, is_system: false,
    is_terms_page: false, status: 'draft', current_version_id: null, noindex: true,
    slug: 'notre-histoire', display_title: 'Notre histoire', display_version_number: 2,
    last_modified_at: '2026-12-17T09:00:00Z', last_author_name: 'Admin Test',
  },
];

describe('ContentPagesPageComponent (P1.4g)', () => {
  it('lists system and free pages with status, version, date and author', async () => {
    await TestBed.configureTestingModule({
      imports: [ContentPagesPageComponent],
      providers: [
        provideRouter([]),
        provideHttpClient(),
        provideHttpClientTesting(),
        { provide: AdminScopeService, useValue: { activeStore: signal(STORE) } },
        { provide: AdminAuthService, useValue: { canManageCms: signal(true) } },
      ],
    }).compileComponents();
    const fixture = TestBed.createComponent(ContentPagesPageComponent);
    fixture.detectChanges();
    const http = TestBed.inject(HttpTestingController);
    http.expectOne((r) => r.url.endsWith('/api/admin/v1/cms/pages')).flush(PAGES);
    await fixture.whenStable();
    fixture.detectChanges();
    const el = fixture.nativeElement as HTMLElement;
    const rows = el.querySelectorAll('[data-testid=cms-page-row]');
    expect(rows.length).toBe(3);
    expect(rows[0].textContent).toContain('Mentions légales');
    expect(rows[0].textContent).toContain('Version 1');
    expect(rows[0].textContent).toContain('Léa Martin');
    expect(rows[1].querySelector('a')?.getAttribute('href')).toBe('/content/terms');
    expect(rows[2].textContent).toContain('Non indexée');
    expect(el.querySelector('a[href="/content/pages/new"]')).not.toBeNull();
    http.verify();
  });
});
