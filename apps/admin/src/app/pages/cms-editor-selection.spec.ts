import type { CmsPageVersionDto } from '@gelyan/sdk-angular';
import { describe, expect, it } from 'vitest';

import { selectCmsEditorVersion } from './cms-editor-selection';

function version(
  versionNumber: number,
  overrides: Partial<CmsPageVersionDto> = {},
): CmsPageVersionDto {
  return {
    id: `v${versionNumber}`,
    page_id: 'page',
    version_number: versionNumber,
    title: `Version ${versionNumber}`,
    created_at: '2026-01-01T00:00:00Z',
    is_current: false,
    published_at: null,
    body_html: '<p>Texte</p>',
    ...overrides,
  };
}

describe('CMS editor version selection', () => {
  it('reopens the current publication, not an older draft kept in history', () => {
    const current = version(3, { is_current: true, published_at: '2026-01-03T00:00:00Z' });
    const olderDraft = version(2);
    expect(selectCmsEditorVersion([current, olderDraft], false)).toBe(current);
  });

  it('prefers a draft created after the current publication', () => {
    const current = version(3, { is_current: true, published_at: '2026-01-03T00:00:00Z' });
    const newerDraft = version(4);
    expect(selectCmsEditorVersion([newerDraft, current], false)).toBe(newerDraft);
  });

  it('keeps the explicit current choice immediately after publishing', () => {
    const current = version(3, { is_current: true, published_at: '2026-01-03T00:00:00Z' });
    const newerDraft = version(4);
    expect(selectCmsEditorVersion([newerDraft, current], true)).toBe(current);
  });

  it('selects the latest draft when the page has never been published', () => {
    const older = version(1);
    const newer = version(2);
    expect(selectCmsEditorVersion([older, newer], false)).toBe(newer);
  });
});
