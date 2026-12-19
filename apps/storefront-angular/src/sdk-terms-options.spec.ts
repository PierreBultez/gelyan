import { getStorefrontTerms } from '@gelyan/sdk-core';
import { afterEach, describe, expect, it, vi } from 'vitest';

function termsResponse(): Response {
  return {
    status: 200,
    text: async () => JSON.stringify({ version: 'v1', text: 'Texte v1' }),
    headers: new Headers(),
  } as Response;
}

describe('sdk-core store-scoped sale terms', () => {
  afterEach(() => vi.unstubAllGlobals());

  it('keeps HTTP options on the request when no store selector is given', async () => {
    const controller = new AbortController();
    const fetchMock = vi.fn(async (input: unknown, init?: RequestInit) => {
      expect(input).toBe('/api/store/v1/terms');
      expect(init?.signal).toBe(controller.signal);
      expect(init?.headers).toEqual({ 'X-Trace': 'p14g' });
      return termsResponse();
    });
    vi.stubGlobal('fetch', fetchMock);

    const result = await getStorefrontTerms(undefined, {
      headers: { 'X-Trace': 'p14g' },
      signal: controller.signal,
    });
    expect(fetchMock).toHaveBeenCalledTimes(1);
    expect(result.status).toBe(200);
  });

  it('puts only the store selector in the URL and leaves options in the fetch request', async () => {
    const controller = new AbortController();
    const fetchMock = vi.fn(async (input: unknown, init?: RequestInit) => {
      expect(input).toBe('/api/store/v1/terms?store=beta');
      expect(init?.signal).toBe(controller.signal);
      expect(init?.headers).toEqual({ 'X-Trace': 'p14g' });
      return termsResponse();
    });
    vi.stubGlobal('fetch', fetchMock);

    await getStorefrontTerms(
      { store: 'beta' },
      { headers: { 'X-Trace': 'p14g' }, signal: controller.signal },
    );
    expect(fetchMock).toHaveBeenCalledTimes(1);
  });
});
