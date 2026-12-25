import { HttpRequest } from '@angular/common/http';
import { TestBed } from '@angular/core/testing';

import { API_ORIGIN } from './api-origin';
import { ABSOLUTE_RESOURCE_URLS, isPublicCatalogRequest, transferredResource } from './transferred-resource';

const allowed = (url: string) => isPublicCatalogRequest(new HttpRequest('GET', url));

describe('answers written in the server HTML', () => {
  it('are the public catalogue ones only', () => {
    for (const path of ['bootstrap', 'home', 'resolve', 'search', 'categories/c1/products']) {
      expect(allowed(`https://boutique.example.test/api/store/v1/${path}`), path).toBe(true);
    }
    for (const path of ['cart', 'terms', 'contact-form-token', 'customer/me', 'order-tracking/lookup', 'home/x']) {
      expect(allowed(`/api/store/v1/${path}`), path).toBe(false);
    }
    expect(allowed('/api/admin/v1/home')).toBe(false);
    expect(isPublicCatalogRequest(new HttpRequest('DELETE', '/api/store/v1/home'))).toBe(false);
  });

  it('are read under the origin the server stored them with', () => {
    TestBed.configureTestingModule({
      providers: [
        { provide: ABSOLUTE_RESOURCE_URLS, useValue: true },
        { provide: API_ORIGIN, useValue: 'https://boutique.example.test' },
      ],
    });
    const { request } = TestBed.runInInjectionContext(transferredResource);
    expect(request!({ url: '/api/store/v1/home' }).url).toBe('https://boutique.example.test/api/store/v1/home');
  });
});
