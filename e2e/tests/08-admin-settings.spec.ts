import { expect as baseExpect, test, type APIRequestContext } from '@playwright/test';
import { adminApi, E2E, expectNoAxeViolations, respectAdminReadRateLimit, VIEWPORTS } from '../support/env';

test.describe.configure({ timeout: 120_000 });
const expect = baseExpect.configure({ timeout: 65_000 });

let signedIn: Awaited<ReturnType<APIRequestContext['storageState']>>;
const pages = [
  { path: 'tax', title: 'Fiscalité (TVA)', content: 'Taux en vigueur · France', role: 'region' },
  { path: 'payments', title: 'Paiements', content: 'État de Stripe', role: 'heading' },
  { path: 'shipping', title: 'Livraison', content: 'Table des tarifs de livraison', role: 'region' },
  { path: 'search', title: 'Recherche', content: 'État de l’indexation', role: 'heading' },
  { path: 'stores', title: 'Boutiques & canaux', content: 'Catégorie racine', role: 'heading' },
  { path: 'extensions', title: 'Extensions', content: 'Aucune extension tiers installée' },
] as const;

test.beforeAll(async () => {
  const admin = await adminApi();
  try { signedIn = await admin.storageState(); }
  finally { await admin.dispose(); }
});

for (const viewport of VIEWPORTS) {
  for (const settings of pages) {
    test(`Settings ${settings.path} passes axe and reflows · ${viewport.name}`, async ({ context, page }) => {
      await context.addCookies(signedIn.cookies);
      await respectAdminReadRateLimit(page);
      await page.setViewportSize({ width: viewport.width, height: viewport.height });
      await page.goto(`${E2E.apiUrl}/admin/settings/${settings.path}`);
      await expect(page.getByRole('heading', { level: 1, name: settings.title })).toBeVisible();
      const content = 'role' in settings ? page.getByRole(settings.role, { name: settings.content }).first() : page.getByText(settings.content);
      await expect(content).toBeVisible();
      await expectNoAxeViolations(page, `${settings.path} at ${viewport.width}px`);
      expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(viewport.width);
    });
  }
}
