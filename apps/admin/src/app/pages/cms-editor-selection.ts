import type { CmsPageVersionDto } from '@gelyan/sdk-angular';

/**
 * Version to load in the CMS editor.
 *
 * A reopened page must show its current publication, not an older draft kept in the immutable
 * history. Only a draft created after the current version is a live candidate; an explicit
 * choice (for example immediately after publishing) keeps the current version.
 */
export function selectCmsEditorVersion(
  versions: CmsPageVersionDto[],
  preferCurrent: boolean,
): CmsPageVersionDto | undefined {
  const latest = (items: CmsPageVersionDto[]): CmsPageVersionDto | undefined =>
    items.reduce<CmsPageVersionDto | undefined>(
      (best, version) => (!best || version.version_number > best.version_number ? version : best),
      undefined,
    );
  const current = versions.find((version) => version.is_current) ?? latest(versions);
  const latestDraft = latest(versions.filter((version) => !version.published_at));
  const newerDraft =
    latestDraft && latestDraft.version_number > (current?.version_number ?? 0)
      ? latestDraft
      : undefined;
  return preferCurrent ? current : (newerDraft ?? current);
}
