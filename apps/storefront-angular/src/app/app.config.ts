import { provideHttpClient, withFetch, withInterceptors } from '@angular/common/http';
import { type ApplicationConfig, provideBrowserGlobalErrorListeners } from '@angular/core';
import {
  provideClientHydration,
  withEventReplay,
  withHttpTransferCacheOptions,
} from '@angular/platform-browser';
import { provideRouter, withComponentInputBinding, withInMemoryScrolling } from '@angular/router';

import { routes } from './app.routes';
import {
  apiOriginInterceptor,
  cartTokenInterceptor,
  forwardedForInterceptor,
  ssrTimeoutInterceptor,
} from './core/api-origin';
import { provideEarlyForms } from './core/early-forms';
import { provideGelyanImageLoader } from './core/media-image';
import { ABSOLUTE_RESOURCE_URLS, isPublicCatalogRequest } from './core/transferred-resource';

export const appConfig: ApplicationConfig = {
  providers: [
    provideBrowserGlobalErrorListeners(),
    provideGelyanImageLoader(),
    { provide: ABSOLUTE_RESOURCE_URLS, useValue: true },
    provideRouter(
      routes,
      withComponentInputBinding(),
      withInMemoryScrolling({ scrollPositionRestoration: 'enabled', anchorScrolling: 'enabled' }),
    ),
    provideClientHydration(
      withEventReplay(),
      withHttpTransferCacheOptions({
        includeHeaders: ['cache-control'],
        // `/bootstrap`, and any answer showing a dated price reduction, are `no-cache`: a cache must
        // ask again, but the page being hydrated was drawn from this very answer.
        includeNonCacheableRequests: true,
        filter: isPublicCatalogRequest,
      }),
    ),
    provideEarlyForms(),
    provideHttpClient(
      withFetch(),
      withInterceptors([apiOriginInterceptor, cartTokenInterceptor, forwardedForInterceptor, ssrTimeoutInterceptor]),
    ),
  ],
};
