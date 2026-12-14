import { describe, expect, it } from 'vitest';

import shared from '../../../../../crates/gelyan-core/data/passwords/policy-vectors.json';
import { policyMessage } from './account-text';
import { localPolicy, localViolations } from './password-policy';

interface Vector {
  note: string;
  password: string;
  email?: string;
  rules: string[];
}

describe('local password policy', () => {
  it('decides the shared conformance vectors like the server (spec §2)', () => {
    const vectors = (shared as { vectors: Vector[] }).vectors;
    expect(vectors.length).toBeGreaterThanOrEqual(15);
    for (const v of vectors) {
      expect(localViolations(v.password, v.email), v.note).toEqual(v.rules);
    }
  });

  it('counts Unicode scalar values, not UTF-16 units', () => {
    const astral = 'Aa1!' + 'x'.repeat(94) + '\u{1F600}'.repeat(30);
    expect(astral.length).toBe(158);
    expect(localPolicy(astral).length).toBe(128);
    expect(localPolicy(astral).tooLong).toBe(false);
  });

  it('gives the too_long reason when it applies', () => {
    expect(policyMessage(localViolations('Aa1!' + 'x'.repeat(125)))).toBe(
      'Choisissez un mot de passe de 128 caractères au plus.',
    );
  });
});
