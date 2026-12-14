import { frozenPickupPoint, publicPickupPointOf } from '../core/cart-state.service';
import {
  PICKUP_RECIPIENT_NAME_MAX,
  pickupNameError,
  pickupRecipientFieldInError,
} from './checkout-page.component';

describe('Checkout pick-up review fixes (P1.4b)', () => {
  it('aligns recipient name rules with the API: trimmed, 1–120 characters (P14B-027)', () => {
    expect(pickupNameError('Marie', 'Le prénom du destinataire')).toBeUndefined();
    expect(pickupNameError('', 'Le prénom du destinataire')).toBeUndefined(); // `required` reports it
    expect(pickupNameError('   ', 'Le prénom du destinataire')?.message).toBe(
      'Le prénom du destinataire est obligatoire.',
    );
    expect(pickupNameError('a'.repeat(PICKUP_RECIPIENT_NAME_MAX), 'Le nom du destinataire')).toBeUndefined();
    expect(pickupNameError(` ${'a'.repeat(PICKUP_RECIPIENT_NAME_MAX)} `, 'Le nom du destinataire')).toBeUndefined();
    expect(pickupNameError('a'.repeat(PICKUP_RECIPIENT_NAME_MAX + 1), 'Le nom du destinataire')?.message).toBe(
      'Le nom du destinataire ne doit pas dépasser 120 caractères.',
    );
  });

  it('focuses the recipient field the API reported, in DOM order (P14B-027)', () => {
    expect(
      pickupRecipientFieldInError({ first_name: ['Le prénom du destinataire ne doit pas dépasser 120 caractères.'] }),
    ).toEqual({ id: 'pickupFirstName', message: 'Le prénom du destinataire ne doit pas dépasser 120 caractères.' });
    expect(pickupRecipientFieldInError({ last_name: ['x'], phone: ['y'] })?.id).toBe('pickupLastName');
    expect(pickupRecipientFieldInError({ phone: ['Saisissez un numéro'] })?.id).toBe('pickupPhone');
    expect(pickupRecipientFieldInError(undefined)).toBeNull();
    expect(pickupRecipientFieldInError({ other: ['z'] })).toBeNull();
  });

  it('rebuilds the frozen point of a payment retry from the problem extension (P14B-019)', () => {
    const ext = {
      carrier_code: 'mondial_relay',
      point_id: 'FR-066974',
      name: 'TABAC DE LA ROQUETTE',
      street_lines: ['2 rue déplacée'],
      postcode: '75011',
      city: 'PARIS',
      country_code: 'FR',
    };
    const fields = publicPickupPointOf(ext);
    expect(frozenPickupPoint(fields, 'Point relais Mondial Relay')).toEqual({
      methodLabel: 'Point relais Mondial Relay',
      name: 'TABAC DE LA ROQUETTE',
      addressLines: ['2 rue déplacée', '75011 PARIS', 'FR'],
      pointId: 'FR-066974',
    });
    expect(publicPickupPointOf(undefined)).toBeNull();
    expect(publicPickupPointOf({ ...ext, street_lines: 'x' })).toBeNull();
    expect(frozenPickupPoint(null, 'x')).toBeNull();
  });
});
