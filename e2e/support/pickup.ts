import { existsSync, readFileSync, readdirSync, statSync } from 'node:fs';
import { resolve } from 'node:path';
import { type Page, expect as baseExpect } from '@playwright/test';

import { choose } from './env';

/** Helpers of the pick-up point specs, whatever the carrier. */
const STATE_DIR = resolve(__dirname, '../../.gelyan-e2e');
export const RECIPIENT_PHONE = '06 44 55 66 77';
export const RECIPIENT_PHONE_E164 = '+33644556677';
const expect = baseExpect.configure({ timeout: 30_000 });

export async function mailedMessage(to: string, pattern: RegExp, after = 0): Promise<string> {
  const dir = resolve(STATE_DIR, 'mail');
  let found = '';
  await expect
    .poll(
      () => {
        if (!existsSync(dir)) return '';
        let newest = 0;
        for (const entry of readdirSync(dir, { withFileTypes: true }).filter((f) => f.isFile())) {
          const file = resolve(dir, entry.name);
          const at = statSync(file).mtimeMs;
          if (at < after || at < newest) continue;
          const text = readFileSync(file, 'utf8');
          const recipient = /^To: (.*)$/m.exec(text)?.[1]?.trim().toLowerCase();
          if (recipient === to.toLowerCase() && pattern.test(text)) {
            newest = at;
            found = text;
          }
        }
        return found;
      },
      { message: `an email to ${to} matching ${pattern}` },
    )
    .not.toBe('');
  return found;
}

/**
 * Service logs hold a line of the API and the given non-sensitive witness of the journey just run,
 * so the negative assertions that follow can never pass on an empty or silenced log (P14B-031).
 */
export function servicesLogWithWitness(witnesses: string[]): string {
  const logs = readFileSync(resolve(STATE_DIR, 'services.log'), 'utf8');
  expect(logs.includes('[api] '), 'API log captured').toBe(true);
  for (const witness of witnesses) {
    expect(logs.includes(witness), `witness log line « ${witness} » present`).toBe(true);
  }
  return logs;
}

export function attachNoExternalRequestsGuard(page: Page): string[] {
  const externalUrls: string[] = [];
  page.on('request', (req) => {
    const raw = req.url();
    if (!raw.startsWith('http://') && !raw.startsWith('https://')) return;
    const host = new URL(raw).hostname;
    if (host !== '127.0.0.1' && host !== 'localhost') {
      externalUrls.push(raw);
    }
  });
  return externalUrls;
}

export async function fillBillingAndRecipient(page: Page, email?: string): Promise<void> {
  if (email && (await page.locator('#email').count()) > 0) {
    await page.locator('#email').fill(email);
  }
  await page.locator('#firstName').fill('Camille');
  await page.locator('#lastName').fill('Laurent');
  await page.locator('#street1').fill('10 rue de Rivoli');
  await page.locator('#postcode').fill('75001');
  await page.locator('#city').fill('Paris');
  await page.locator('#pickupFirstName').fill('Camille');
  await page.locator('#pickupLastName').fill('Laurent');
  await page.locator('#pickupPhone').fill(RECIPIENT_PHONE);
  await choose(page, 'radio', /Virement bancaire/);
  await choose(page, 'checkbox', /Conditions Générales|conditions générales/i);
}

/**
 * Search pick-up points and wait for this search's answer: the previous list may still be on
 * screen while it is replaced, and a card ticked there disappears.
 */
export async function searchPickupPoints(page: Page, postcode: string): Promise<void> {
  await page.getByTestId('pickup-postcode').fill(postcode);
  const answered = page.waitForResponse(
    (r) => r.url().includes('/api/store/v1/pickup-points') && r.request().method() === 'GET',
  );
  await page.getByTestId('pickup-search-btn').click();
  await answered;
}

/** Tick the card at `index`, retrying while the list that answered the search renders. */
export async function tickPickupPoint(page: Page, index: number): Promise<void> {
  const radio = page.getByTestId('pickup-point-card').nth(index).locator('input[type="radio"]');
  await expect(async () => {
    await radio.check({ force: true, timeout: 2_000 });
    await expect(radio).toBeChecked({ timeout: 1_000 });
  }).toPass();
}
