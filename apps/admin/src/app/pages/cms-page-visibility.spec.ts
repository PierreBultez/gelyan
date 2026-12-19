import { describe, expect, it } from 'vitest';

import { isCmsPagePubliclyLive } from './cms-page-visibility';

describe('CMS effective visibility', () => {
  it('treats an initial system page as live even without merchant text', () => {
    expect(
      isCmsPagePubliclyLive({ is_system: true, status: 'draft', current_version_id: null }),
    ).toBe(true);
  });

  it('treats a free draft as private', () => {
    expect(
      isCmsPagePubliclyLive({ is_system: false, status: 'draft', current_version_id: null }),
    ).toBe(false);
  });

  it('treats a free page with a published current version as live', () => {
    expect(
      isCmsPagePubliclyLive({
        is_system: false,
        status: 'published',
        current_version_id: 'version-1',
      }),
    ).toBe(true);
  });

  it('does not announce a redirect for a published status without a current version', () => {
    expect(
      isCmsPagePubliclyLive({ is_system: false, status: 'published', current_version_id: null }),
    ).toBe(false);
  });
});
