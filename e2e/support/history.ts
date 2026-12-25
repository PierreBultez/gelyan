import { execFileSync } from 'node:child_process';

import { expect } from '@playwright/test';

import { E2E } from './env';

/** Run a query as the schema owner of the disposable database. */
export function ownerSql(query: string): string {
  const password = process.env['GELYAN_DEV_MIGRATOR_PASSWORD'] ?? 'gelyan_migrator_dev';
  const host = process.env['GELYAN_DEV_PG'] ?? '127.0.0.1:5432';
  const db = `postgres://gelyan_migrator:${encodeURIComponent(password)}@${host}/${E2E.db}`;
  return execFileSync('psql', [db, '-v', 'ON_ERROR_STOP=1', '-qAtc', query], {
    encoding: 'utf8',
  }).trim();
}

/**
 * Wait until the projector recorded every price. Before that, a 30-day reference stays hidden, and
 * the number of verified products can grow between a preview and its confirmation, so the Admin
 * rightly asks again (P14I-050). The 600 variants take about 90 seconds in a debug build.
 */
export async function historyCaughtUp(): Promise<void> {
  await expect
    .poll(
      () =>
        ownerSql(`SELECT count(*) FROM cart_offer_channels ch
             WHERE swept_revision < head_revision OR partition_revision < partition_dirty_revision
                OR EXISTS (SELECT 1 FROM cart_offer_progress p WHERE p.channel_id = ch.channel_id
                             AND p.next_boundary <= cart_offer_clock() AND NOT p.blocked)`),
      { timeout: 300_000, intervals: [1_000] },
    )
    .toBe('0');
}
