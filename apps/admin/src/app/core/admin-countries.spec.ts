import { adminCountryName } from './admin-countries';

describe('adminCountryName (P14I-053)', () => {
  it('names countries in French, Northern Ireland included, never by their code', () => {
    expect(adminCountryName('BE')).toBe('Belgique');
    expect(adminCountryName('DE')).toBe('Allemagne');
    expect(adminCountryName('XI')).toBe('Irlande du Nord');
    expect(adminCountryName('xi')).toBe('Irlande du Nord');
  });
});
