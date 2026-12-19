import type { CmsPageSummaryDto } from '@gelyan/sdk-angular';

/**
 * Whether a CMS page is effectively served by the storefront, matching the server rule:
 * a system page always exposes its generated block, while a free page is public only when its
 * current version is published.
 */
export function isCmsPagePubliclyLive(
  summary: Pick<CmsPageSummaryDto, 'is_system' | 'status' | 'current_version_id'>,
): boolean {
  return summary.is_system || (summary.status === 'published' && summary.current_version_id != null);
}
