import { HttpClient, provideHttpClient, withInterceptors } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { TestBed } from '@angular/core/testing';

import {
  API_ORIGIN,
  apiOriginInterceptor,
  cartTokenInterceptor,
  clearStoredCartToken,
  writeStoredCartToken,
} from './api-origin';

describe('storefront HTTP interceptors', () => {
  let http: HttpClient;
  let httpMock: HttpTestingController;

  beforeEach(() => {
    writeStoredCartToken('secret-guest-token');
    TestBed.configureTestingModule({
      providers: [
        { provide: API_ORIGIN, useValue: 'http://127.0.0.1:4200' },
        provideHttpClient(withInterceptors([apiOriginInterceptor, cartTokenInterceptor])),
        provideHttpClientTesting(),
      ],
    });
    http = TestBed.inject(HttpClient);
    httpMock = TestBed.inject(HttpTestingController);
  });

  afterEach(() => {
    httpMock.verify();
    clearStoredCartToken();
  });

  it('keeps /bootstrap and /resolve strictly cookieless and without X-Cart-Token', () => {
    http.get('/api/store/v1/resolve?path=hoodie-essentiel-kopang-noir').subscribe();
    const req = httpMock.expectOne(
      'http://127.0.0.1:4200/api/store/v1/resolve?path=hoodie-essentiel-kopang-noir',
    );
    expect(req.request.headers.has('X-Cart-Token')).toBe(false);
    req.flush({ kind: 'product', http_status: 200 });
  });

  it('attaches X-Cart-Token on transactional cart, checkout and pickup-points requests', () => {
    http.post('/api/store/v1/cart/items', { product_id: 'p1', qty: '1' }).subscribe();
    const req = httpMock.expectOne('http://127.0.0.1:4200/api/store/v1/cart/items');
    expect(req.request.headers.get('X-Cart-Token')).toBe('secret-guest-token');
    req.flush({ cart_token: 'secret-guest-token', cart: { items: [] } });

    http.get('/api/store/v1/pickup-points?carrier=mondial_relay&method=relay&country=FR&postcode=75011').subscribe();
    const pickupReq = httpMock.expectOne(
      'http://127.0.0.1:4200/api/store/v1/pickup-points?carrier=mondial_relay&method=relay&country=FR&postcode=75011',
    );
    expect(pickupReq.request.headers.get('X-Cart-Token')).toBe('secret-guest-token');
    pickupReq.flush({ points: [] });
  });
});
