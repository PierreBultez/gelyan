import { HttpErrorResponse } from '@angular/common/http';
import { TimeoutError } from 'rxjs';

/** Parsed RFC 9457 `application/problem+json` body (`type = urn:gelyan:error:<code>`). */
export interface Problem {
  /** Short error code taken from `urn:gelyan:error:<code>` (e.g. `price_changed`). */
  code: string;
  status: number;
  title: string | null;
  detail: string | null;
  /** Extension members (`order_id`, `order_number`, `tracking_token`, `errors`…). */
  extensions: Readonly<Record<string, unknown>>;
}

const URN_PREFIX = 'urn:gelyan:error:';

/** Extract the RFC 9457 problem from an HTTP error, or `null` when the body is not one. */
export function problemOf(err: unknown): Problem | null {
  if (err instanceof TimeoutError) {
    return { code: 'no_answer', status: 0, title: null, detail: null, extensions: {} };
  }
  if (!(err instanceof HttpErrorResponse)) {
    return null;
  }
  const body: unknown = err.error;
  if (!body || typeof body !== 'object') {
    return err.status === 0 ? { code: 'network_error', status: 0, title: null, detail: null, extensions: {} } : null;
  }
  const record = body as Record<string, unknown>;
  const type = typeof record['type'] === 'string' ? record['type'] : '';
  if (!type.startsWith(URN_PREFIX)) {
    return null;
  }
  const { type: _type, title, status, detail, instance: _instance, ...extensions } = record;
  return {
    code: type.slice(URN_PREFIX.length),
    status: typeof status === 'number' ? status : err.status,
    title: typeof title === 'string' ? title : null,
    detail: typeof detail === 'string' ? detail : null,
    extensions,
  };
}

/**
 * Customer-facing French copy for every storefront error code (README §7: factual, verb-first,
 * no exclamation marks, no urgency). The API `detail` is English and technical: never shown as is.
 */
const PROBLEM_MESSAGES: Readonly<Record<string, string>> = {
  price_changed:
    'Le montant de votre commande a changé. Le récapitulatif est à jour : vérifiez-le, puis validez à nouveau.',
  out_of_stock: 'Un article de votre panier n’est plus disponible dans la quantité demandée. Modifiez votre panier.',
  product_unavailable: 'Un article de votre panier n’est plus en vente. Retirez-le de votre panier pour commander.',
  shipping_method_required: 'Choisissez un mode de livraison pour commander.',
  invalid_shipping_method: 'Ce mode de livraison n’est plus proposé pour votre adresse. Choisissez-en un autre.',
  pickup_search_unavailable:
    'La recherche de points relais est momentanément indisponible. Réessayez, ou choisissez un autre mode de livraison s’il y en a un.',
  pickup_point_unavailable:
    'Ce point relais n’est plus disponible pour votre colis. Veuillez choisir un autre point relais.',
  pickup_point_required: 'Choisissez un point relais pour ce mode de livraison.',
  pickup_country_unavailable:
    'Ce mode de livraison ne dessert pas ce pays pour votre colis. Choisissez un autre pays ou un autre mode de livraison.',
  cart_changed:
    'Votre panier ou votre point relais a changé entre-temps. Vérifiez le récapitulatif, puis validez à nouveau.',
  pickup_point_not_expected: 'Ce mode de livraison ne nécessite pas de point relais.',
  invalid_pickup_recipient:
    'Vérifiez le prénom, le nom et le numéro de téléphone mobile du destinataire.',
  invalid_postcode: 'Saisissez un code postal valide pour le pays choisi.',
  too_many_requests: 'Trop de recherches effectuées. Patientez quelques instants avant de réessayer.',
  payment_initiation_failed:
    'Votre commande est enregistrée, mais le paiement n’a pas pu être lancé. Relancez le paiement ci-dessous.',
  payment_provider_disabled: 'Ce moyen de paiement n’est pas disponible pour le moment. Choisissez-en un autre.',
  payment_provider_mismatch: 'Cette commande ne peut être payée qu’avec le moyen de paiement choisi au départ.',
  order_not_retryable: 'Cette commande ne peut plus être payée en ligne. Elle est peut-être déjà payée ou annulée.',
  order_already_paid: 'Cette commande est déjà payée. Aucun nouveau paiement n’est nécessaire.',
  order_not_pending: 'Cette commande ne peut plus être payée en ligne. Elle est peut-être déjà payée ou annulée.',
  order_expired: 'Le délai de paiement de cette commande est dépassé. Elle a été annulée.',
  order_expiry_window_exhausted:
    'Le délai de réservation des articles est écoulé. Passez une nouvelle commande depuis le panier.',
  payment_attempt_in_progress:
    'Un paiement est déjà en cours d’ouverture pour cette commande. Réessayez dans une minute.',
  payment_processing:
    'Votre paiement précédent est en cours de traitement par la banque. Attendez sa confirmation avant de réessayer.',
  cart_already_converted: 'Ce panier a déjà donné lieu à une commande.',
  cart_expired: 'Votre panier a expiré. Ajoutez de nouveau vos articles.',
  empty_cart: 'Votre panier est vide.',
  coupon_invalid: 'Ce code promo n’est pas valide.',
  coupon_expired: 'Ce code promo a expiré.',
  coupon_usage_exhausted: 'Ce code promo a atteint sa limite d’utilisation.',
  promotion_usage_exhausted:
    'Une offre de votre panier a atteint sa limite d’utilisation. Vérifiez le nouveau total avant de confirmer.',
  order_total_zero:
    'Une commande à 0 € ne peut pas être payée en ligne. Retirez le code promo ou ajoutez un article, puis validez à nouveau.',
  too_many_attempts: 'Trop de tentatives. Patientez avant de saisir un nouveau code promo.',
  validation_failed: 'Certaines informations sont invalides. Vérifiez les champs signalés.',
  forbidden: 'Ce lien de paiement n’est pas valide pour cette commande.',
  not_found: 'Commande introuvable.',
  checkout_closed: 'Les commandes en ligne sont fermées. Aucune commande n’a été créée.',
  terms_version_mismatch:
    'Les conditions générales de vente ont changé. Rechargez la page, relisez-les, puis validez à nouveau.',
  service_unavailable: 'La boutique est momentanément indisponible. Réessayez dans quelques minutes.',
  rate_limited: 'Trop de tentatives. Patientez une minute, puis réessayez.',
  no_answer: 'La boutique ne répond pas. Vérifiez votre connexion, puis réessayez.',
  network_error: 'Connexion au serveur impossible. Vérifiez votre connexion, puis réessayez.',
};

/**
 * Problem of a failed file download. Blob endpoints (invoice and credit-note PDFs) receive their
 * `application/problem+json` error body as a `Blob` too: decode it, then read it like any other
 * error. A non-JSON body gives `null` (or `network_error` for a transport failure).
 */
export async function problemOfDownload(err: unknown): Promise<Problem | null> {
  if (err instanceof HttpErrorResponse && err.error instanceof Blob) {
    let body: unknown = null;
    try {
      body = JSON.parse(await err.error.text());
    } catch {
      body = null;
    }
    return problemOf(
      new HttpErrorResponse({ error: body, status: err.status, statusText: err.statusText, headers: err.headers, url: err.url ?? undefined }),
    );
  }
  return problemOf(err);
}

/** French message for an error: known problem code, else the given fallback. */
export function problemMessage(err: unknown, fallback: string): string {
  const problem = problemOf(err);
  if (problem?.code === 'too_many_requests') {
    const rawRetry = problem.extensions['retry_after_seconds'];
    if (typeof rawRetry === 'number' && Number.isFinite(rawRetry) && rawRetry > 0) {
      const minutes = Math.ceil(rawRetry / 60);
      return minutes <= 1
        ? 'Trop de recherches effectuées. Patientez une minute avant de réessayer.'
        : `Trop de recherches effectuées. Patientez ${minutes} minutes avant de réessayer.`;
    }
    return PROBLEM_MESSAGES['too_many_requests']!;
  }
  if (problem?.code === 'too_many_attempts') {
    const rawRetry = problem.extensions['retry_after_seconds'];
    if (typeof rawRetry === 'number' && Number.isFinite(rawRetry) && rawRetry > 0) {
      const minutes = Math.ceil(rawRetry / 60);
      return minutes <= 1
        ? 'Trop de tentatives. Patientez une minute avant de saisir un nouveau code promo.'
        : `Trop de tentatives. Patientez ${minutes} minutes avant de saisir un nouveau code promo.`;
    }
    return PROBLEM_MESSAGES['too_many_attempts']!;
  }
  if (problem && PROBLEM_MESSAGES[problem.code]) {
    return PROBLEM_MESSAGES[problem.code]!;
  }
  if (err instanceof HttpErrorResponse && err.status === 429) {
    return PROBLEM_MESSAGES['rate_limited']!;
  }
  return fallback;
}

/** Read a string extension member (`order_id`, `order_number`, `tracking_token`). */
export function problemString(problem: Problem | null, key: string): string | null {
  const value = problem?.extensions[key];
  return typeof value === 'string' && value.length > 0 ? value : null;
}
