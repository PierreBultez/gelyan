import { defineConfig } from 'orval';

export default defineConfig({
  sdkCore: {
    input: {
      target: './openapi.json',
    },
    output: {
      target: './packages/sdk-core/src/generated/endpoints.ts',
      schemas: './packages/sdk-core/src/generated/model',
      client: 'fetch',
      mode: 'split',
      clean: true,
      override: {
        operations: {
          exportAdminOrdersCsv: {
            // Keep the downloadable response binary and decode JSON Problem Details on failures.
            fetch: { forceSuccessResponse: true },
          },
          downloadAdminInvoicePdf: { fetch: { forceSuccessResponse: true } },
          downloadAdminCreditMemoPdf: { fetch: { forceSuccessResponse: true } },
        },
      },
    },
  },
  sdkAngular: {
    input: {
      target: './openapi.json',
    },
    output: {
      target: './packages/sdk-angular/src/generated/endpoints.ts',
      schemas: './packages/sdk-angular/src/generated/model',
      client: 'angular',
      mode: 'split',
      clean: true,
      override: {
        angular: {
          provideIn: 'root',
          retrievalClient: 'both',
        },
      },
    },
  },
});
