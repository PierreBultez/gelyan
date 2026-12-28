import { envFlag, maintenanceHtml } from './demo-mode';

describe('demo mode of the storefront server (P1.5d)', () => {
  it('reads the flag as the API server does', () => {
    for (const on of ['1', 'true', 'yes', ' TRUE ', 'Yes']) expect(envFlag(on), on).toBe(true);
    for (const off of [undefined, '', '0', 'false', 'no', 'on']) expect(envFlag(off), String(off)).toBe(false);
  });

  it('only a demo shop puts the fictional brand on its maintenance page', () => {
    const source = '<body><header><span class="name">La boutique</span></header></body>';
    const wordmark = '<svg viewBox="0 0 1 1"><title>Kopang</title></svg>\n';
    expect(maintenanceHtml(source, wordmark, false)).toBe(source);
    const demo = maintenanceHtml(source, wordmark, true);
    expect(demo).toContain('Kopang est une marque fictive.');
    expect(demo).toContain('<header><svg class="logo" viewBox="0 0 1 1"><title>Kopang</title></svg></header>');
  });
});
