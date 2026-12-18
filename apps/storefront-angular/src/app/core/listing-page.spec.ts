import { HttpErrorResponse } from '@angular/common/http';

import { SEARCH_UNAVAILABLE_TYPE, isSearchUnavailable } from './listing-page';

describe('isSearchUnavailable (P14F-039)', () => {
  it('accepts only the typed search_unavailable problem', () => {
    const typed = new HttpErrorResponse({ status: 503, error: { type: SEARCH_UNAVAILABLE_TYPE, status: 503 } });
    expect(isSearchUnavailable(typed)).toBe(true);
    const asText = new HttpErrorResponse({ status: 503, error: JSON.stringify({ type: SEARCH_UNAVAILABLE_TYPE }) });
    expect(isSearchUnavailable(asText)).toBe(true);
  });

  it('treats any other 503 as an outage of the page', () => {
    const generic = new HttpErrorResponse({ status: 503, error: { type: 'urn:gelyan:error:service_unavailable' } });
    expect(isSearchUnavailable(generic)).toBe(false);
    expect(isSearchUnavailable(new HttpErrorResponse({ status: 503, error: 'Service Unavailable' }))).toBe(false);
    expect(isSearchUnavailable(new HttpErrorResponse({ status: 400, error: { type: SEARCH_UNAVAILABLE_TYPE } }))).toBe(false);
    expect(isSearchUnavailable(undefined)).toBe(false);
  });
});
