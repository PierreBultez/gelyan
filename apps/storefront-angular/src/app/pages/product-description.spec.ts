import { hasMarkup, plainText } from './product-page.component';

describe('product description rendering (P1.4d)', () => {
  it('keeps line breaks only for plain-text descriptions', () => {
    expect(hasMarkup('Ligne 1\nLigne 2')).toBe(false);
    expect(hasMarkup('<p>Plaid</p>\n<ul><li>laine</li></ul>')).toBe(true);
    expect(hasMarkup('3 < 4 et 5 > 2')).toBe(false);
    expect(hasMarkup(null)).toBe(false);
  });

  it('gives JSON-LD the visible text, never HTML', () => {
    expect(plainText('<p>Laine &amp; coton</p><ul><li>doux&nbsp;au toucher</li></ul>')).toBe(
      'Laine & coton doux au toucher',
    );
    expect(plainText('Texte simple\n')).toBe('Texte simple');
    expect(plainText(undefined)).toBe('');
  });
});
