import { productCountLabel, resultsAnnouncement } from './listing-results.component';

describe('listing results labels', () => {
  it('agrees the count and the announcement in French', () => {
    expect(productCountLabel(0)).toBe('0 produit');
    expect(productCountLabel(1)).toBe('1 produit');
    expect(productCountLabel(2)).toBe('2 produits');
    expect(resultsAnnouncement(0)).toBe('Aucun produit trouvé');
    expect(resultsAnnouncement(1)).toBe('1 produit trouvé');
    expect(resultsAnnouncement(26)).toBe('26 produits trouvés');
  });
});
