import { provideHttpClient, withFetch, withInterceptors } from '@angular/common/http';
import { type ApplicationConfig, provideBrowserGlobalErrorListeners } from '@angular/core';
import {
  provideClientHydration,
  withEventReplay,
  withHttpTransferCacheOptions,
} from '@angular/platform-browser';
import { provideRouter, withComponentInputBinding, withInMemoryScrolling } from '@angular/router';

import { routes } from './app.routes';
import { apiOriginInterceptor, cartTokenInterceptor, forwardedForInterceptor } from './core/api-origin';
import { provideEarlyForms } from './core/early-forms';
import { provideGelyanImageLoader } from './core/media-image';

export const appConfig: ApplicationConfig = {
  providers: [
    provideBrowserGlobalErrorListeners(),
    provideGelyanImageLoader(),
    provideRouter(
      routes,
      withComponentInputBinding(),
      withInMemoryScrolling({ scrollPositionRestoration: 'enabled', anchorScrolling: 'enabled' }),
    ),
    provideClientHydration(
      withEventReplay(),
      withHttpTransferCacheOptions({
        includeHeaders: ['cache-control'],
      }),
    ),
    provideEarlyForms(),
    provideHttpClient(
      withFetch(),
      withInterceptors([apiOriginInterceptor, cartTokenInterceptor, forwardedForInterceptor]),
    ),
  ],
};
