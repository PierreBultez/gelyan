import { HttpErrorResponse } from '@angular/common/http';

export function adminProblemCode(error: unknown): string | null {
  const type = error instanceof HttpErrorResponse ? error.error?.type : null;
  const prefix = 'urn:gelyan:error:';
  return typeof type === 'string' && type.startsWith(prefix) ? type.slice(prefix.length) : null;
}

const PROBLEM_MESSAGES: Readonly<Record<string, string>> = {
  attribute_used_as_variant_axis:
    'Cet attribut est utilisé comme axe de variante sur au moins un produit configurable et ne peut pas être désactivé.',
  attribute_option_code_exists: 'Ce code de valeur existe déjà pour cet attribut.',
  attribute_option_in_use: 'Cette valeur est utilisée par des produits et ne peut pas être supprimée.',
  variant_combination_conflict:
    'Une autre opération vient de créer ou d’utiliser cette combinaison de variantes.',
  variant_axes_mismatch:
    'Les axes sélectionnés ne correspondent pas aux variantes existantes. Modifiez les axes depuis la fiche produit.',
  variant_generation_limit_exceeded:
    'Le plafond de 200 combinaisons par génération est dépassé. Réduisez le nombre de valeurs sélectionnées.',
  attribute_set_locked_by_variants:
    "Le jeu d'attributs ne peut pas être modifié tant que le produit possède des axes ou des variantes.",
  configurable_has_variants:
    'Dissociez ou supprimez d’abord les variantes avant de supprimer ce brouillon configurable.',
  configurable_managed_by_variants:
    'Le prix et le stock d’un produit configurable sont gérés directement sur ses variantes.',
  product_sku_already_exists: 'Ce SKU est déjà utilisé par un autre produit.',
  product_sku_locked: 'Le SKU est verrouillé dès la première publication.',
  product_slug_already_exists: 'Cette adresse est déjà utilisée par un autre produit.',
  invalid_product_attributes:
    'Renseignez les caractéristiques obligatoires avant de publier.',
  withdrawal_changed: 'Le dossier a été modifié. Relisez la fiche avant de confirmer.',
  withdrawal_order_unavailable: 'Aucune commande rapprochable dans cette boutique.',
  withdrawal_requires_follow_up: 'Consignez une tentative et indiquez comment le client peut compléter son dossier.',
  withdrawal_line_unavailable: 'La quantité indiquée dépasse les unités disponibles pour ce dossier.',
  withdrawal_credit_already_created: 'Un avoir est déjà lié à ce dossier pour cette facture.',
  withdrawal_credit_not_available: 'L’avoir exige une décision favorable et des articles acceptés pour cette commande.',
  withdrawal_refund_pending: 'Les remboursements des articles acceptés doivent être confirmés avant la clôture.',
  withdrawal_unpaid_partial: 'La commande est impayée. Vérifiez les articles à maintenir avant toute annulation.',
  privacy_request_changed: 'La demande a été modifiée entre-temps. Relisez la fiche avant de confirmer.',
  privacy_request_not_ready: 'Cette action exige une identité vérifiée et aucun rapprochement à arbitrer.',
  privacy_transition_refused: 'Cette action n’est plus possible à ce stade de la demande.',
  privacy_export_required_first: 'Préparez d’abord l’export : il doit être figé avant l’effacement.',
  privacy_export_exists: 'Un export encore valable existe déjà pour cette demande.',
  privacy_request_incomplete: 'Toutes les demandes doivent être exécutées avant une clôture « satisfaite ».',
  privacy_global_grant_required: 'Cette action exige une habilitation RGPD sur toutes les boutiques.',
  privacy_grant_exists: 'Cette personne dispose déjà d’une habilitation active.',
  privacy_link_unavailable: 'Ce lien n’est plus valable.',
  privacy_archive_scope_required: 'Plusieurs commandes portent ce numéro. Choisissez leur canal.',
  privacy_intake_store_required: 'Choisis une boutique pour cette demande.',
  validation_failed:
    'Certains champs sont incomplets ou invalides. Vérifiez les valeurs saisies (prix, poids, codes).',
  invalid_media: 'Image non prise en charge ou trop volumineuse (JPEG, PNG ou WebP, 10 Mo max).',
  media_too_large: 'Image trop volumineuse (10 Mo maximum).',
};

/**
 * Translate a backend RFC 9457 error into French business wording without ever surfacing raw
 * English `detail` strings or storage field names (AGENTS.md §3.7, README §8).
 */
export function translateAdminApiError(error: unknown, fallback: string): string {
  const code = adminProblemCode(error);
  if (code && Object.prototype.hasOwnProperty.call(PROBLEM_MESSAGES, code)) {
    return PROBLEM_MESSAGES[code];
  }
  return fallback;
}

export function formatAdminApiError(err: unknown, fallback: string): string {
  return translateAdminApiError(err, fallback);
}
