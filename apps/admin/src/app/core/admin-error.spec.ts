import { HttpErrorResponse } from '@angular/common/http';
import { describe, expect, it } from 'vitest';

import {
  adminBlobProblemCode,
  adminFieldError,
  adminProblemCode,
  formatAdminApiError,
  translateAdminApiError,
  translateAdminProblemCode,
} from './admin-error';

function problem(code: string, status = 409): HttpErrorResponse {
  return new HttpErrorResponse({
    status,
    error: { type: `urn:gelyan:error:${code}`, title: 'Problem', errors: { weight_grams: ['Poids invalide.'] } },
  });
}

/** Every P1.4h label error code asked for by the sprints (plus `insufficient_role`). */
const LABEL_ERROR_CODES = [
  'label_not_supported',
  'label_already_exists',
  'label_not_ready',
  'label_file_deleted',
  'label_integrity_failed',
  'shipment_not_labelable',
  'shipment_not_physical',
  'label_configuration_incomplete',
  'label_cancel_refused',
  'label_cancel_unsupported',
  'label_cancel_uncertain',
  'label_void_not_allowed',
  'label_retry_not_allowed',
  'confirmation_required',
  'label_file_delete_failed',
  'label_carrier_unavailable',
  'label_storage_unavailable',
  'erasure_label_files_pending',
  'shipment_changed',
  'label_changed',
  'invalid_shipping_address_snapshot',
  'label_tracking_locked',
  'insufficient_role',
];

describe('admin-error (RFC 9457 → French business wording)', () => {
  it('reads the problem code from an HttpErrorResponse and ignores anything else', () => {
    expect(adminProblemCode(problem('label_already_exists'))).toBe('label_already_exists');
    expect(adminProblemCode(new HttpErrorResponse({ status: 500, error: 'boom' }))).toBeNull();
    expect(adminProblemCode(new Error('network'))).toBeNull();
    expect(adminProblemCode(null)).toBeNull();
  });

  it('maps every P1.4h label error code to clear French, never the raw code', () => {
    for (const code of LABEL_ERROR_CODES) {
      const message = translateAdminApiError(problem(code), 'Repli.');
      expect(message, code).not.toBe('Repli.');
      expect(message, code).not.toContain(code);
      expect(message, code).not.toMatch(/[a-z]+_[a-z]+/);
      expect(message.length, code).toBeGreaterThan(20);
    }
    expect(translateAdminApiError(problem('insufficient_role', 403), 'Repli.')).toBe(
      'Votre rôle ne permet pas cette action.',
    );
    expect(translateAdminApiError(problem('label_not_ready'), 'Repli.')).toContain('pas encore prête');
    expect(translateAdminApiError(problem('label_file_deleted'), 'Repli.')).toContain('supprimé');
    expect(translateAdminApiError(problem('label_integrity_failed'), 'Repli.')).toContain('altéré');
    expect(translateAdminApiError(problem('label_cancel_uncertain'), 'Repli.')).toContain(
      'portail du transporteur',
    );
    expect(translateAdminApiError(problem('label_cancel_uncertain'), 'Repli.')).toContain(
      'réconciliation',
    );
    expect(translateAdminApiError(problem('label_cancel_unsupported'), 'Repli.')).toContain(
      'annulation automatique',
    );
    expect(translateAdminApiError(problem('label_file_delete_failed'), 'Repli.')).toContain(
      'aucune modification n’a été enregistrée',
    );
    expect(translateAdminApiError(problem('label_configuration_incomplete'), 'Repli.')).toContain(
      'configuration d’étiquette',
    );
    // P14H-037: credentials are server environment variables, sender/product live in Livraison.
    const configuration = translateAdminApiError(
      problem('label_configuration_incomplete'),
      'Repli.',
    );
    expect(configuration).toContain('administrateur du serveur');
    expect(configuration).toContain('variables d’environnement');
    expect(configuration).toContain('Livraison');
    expect(configuration).toContain('adresse d’expédition');
    expect(configuration).toContain('code produit');
    // P14H-014: a label-generated tracking row cannot be deleted by hand.
    const locked = translateAdminApiError(problem('label_tracking_locked'), 'Repli.');
    expect(locked).toContain('ajouté par une étiquette');
    expect(locked).toContain('Annulez l’étiquette');
  });

  it('falls back to the caller wording for an unknown code or a non-problem error', () => {
    expect(translateAdminApiError(problem('brand_new_code'), 'Repli.')).toBe('Repli.');
    expect(translateAdminApiError(new HttpErrorResponse({ status: 500 }), 'Repli.')).toBe('Repli.');
    expect(translateAdminApiError('boom', 'Repli.')).toBe('Repli.');
    expect(formatAdminApiError(problem('label_already_exists'), 'Repli.')).toContain(
      'Une étiquette est déjà demandée',
    );
  });

  it('translates a bare problem code when only the code is known', () => {
    expect(translateAdminProblemCode('label_not_ready', 'Repli.')).toContain('pas encore prête');
    expect(translateAdminProblemCode('nope', 'Repli.')).toBe('Repli.');
    expect(translateAdminProblemCode(null, 'Repli.')).toBe('Repli.');
    expect(translateAdminProblemCode(undefined, 'Repli.')).toBe('Repli.');
  });

  it('parses a 409 problem body that arrived as a Blob (blob download responseType)', async () => {
    const blobError = new HttpErrorResponse({
      status: 409,
      error: new Blob([JSON.stringify({ type: 'urn:gelyan:error:label_file_deleted' })], {
        type: 'application/problem+json',
      }),
    });
    expect(await adminBlobProblemCode(blobError)).toBe('label_file_deleted');
    expect(
      translateAdminProblemCode(await adminBlobProblemCode(blobError), 'Repli.'),
    ).toContain('supprimé');

    const integrity = new HttpErrorResponse({
      status: 409,
      error: new Blob([JSON.stringify({ type: 'urn:gelyan:error:label_integrity_failed' })], {
        type: 'application/problem+json',
      }),
    });
    expect(await adminBlobProblemCode(integrity)).toBe('label_integrity_failed');

    // A plain JSON body is read as before.
    expect(await adminBlobProblemCode(problem('label_not_ready'))).toBe('label_not_ready');
    // Malformed or foreign bodies never throw.
    const malformed = new HttpErrorResponse({
      status: 409,
      error: new Blob(['<html>not json</html>'], { type: 'text/html' }),
    });
    expect(await adminBlobProblemCode(malformed)).toBeNull();
    const foreign = new HttpErrorResponse({
      status: 409,
      error: new Blob([JSON.stringify({ type: 'https://example.test/other' })], {
        type: 'application/problem+json',
      }),
    });
    expect(await adminBlobProblemCode(foreign)).toBeNull();
    expect(await adminBlobProblemCode(new Error('network'))).toBeNull();
  });

  it('reads the first server message for a field of a 422 problem', () => {
    expect(adminFieldError(problem('validation_failed', 422), 'weight_grams')).toBe(
      'Poids invalide.',
    );
    expect(adminFieldError(problem('validation_failed', 422), 'other')).toBeNull();
    expect(adminFieldError('boom', 'weight_grams')).toBeNull();
  });
});
