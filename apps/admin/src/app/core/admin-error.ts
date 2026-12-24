import { HttpErrorResponse } from '@angular/common/http';

import { KULAMAIL_CODE_LABELS } from './admin-status-labels';

export function adminProblemCode(error: unknown): string | null {
  const type = error instanceof HttpErrorResponse ? error.error?.type : null;
  const prefix = 'urn:gelyan:error:';
  return typeof type === 'string' && type.startsWith(prefix) ? type.slice(prefix.length) : null;
}

const PROBLEM_MESSAGES: Readonly<Record<string, string>> = {
  ...KULAMAIL_CODE_LABELS,
  import_already_running: 'Un autre import est déjà ouvert. Terminez-le ou annulez-le avant d’en commencer un nouveau.',
  import_state_conflict: 'L’import a changé d’étape entre-temps. La page a été actualisée.',
  file_too_large: 'Un fichier dépasse la taille autorisée. Retirez le dossier « cache » du ZIP ou découpez l’export.',
  mapping_missing: 'Choisissez une correspondance pour chaque valeur du fichier.',
  already_sent: 'Cet e-mail a déjà été remis : aucune relance possible.',
  not_retryable: 'Relance impossible : l’envoi n’est plus dans un état relançable.',
  delivery_changed: 'L’état du message a changé. Relisez-le ci-dessus avant de décider.',
  checked_recently: 'Ce message vient d’être vérifié. Réessayez dans quelques minutes.',
  checks_paused: 'Les vérifications auprès de KulaMail sont en pause. Elles reprendront automatiquement.',
  checks_busy: 'Une autre vérification est en cours. Réessayez dans un instant.',
  checks_daily_limit: 'Le nombre quotidien de vérifications est atteint. Réessayez demain ou vérifiez dans KulaMail.',
  not_closable: 'Cet e-mail n’attend plus de décision.',
  recipient_refused: 'L’adresse a été refusée. Utilisez un autre moyen de remise.',
  relay_changed: 'Le moyen d’envoi a changé. Confirmez la relance avant de continuer.',
  provider_outcome_unresolved: 'Vérifiez d’abord dans KulaMail que ce message n’a pas été accepté.',
  full_access_required: 'Ajoutez la clé à droits étendus pour utiliser cette fonction.',
  recipient_erased: 'L’adresse a été effacée : ce message ne peut plus être suivi.',
  decision_not_applicable: 'Cette confirmation ne correspond plus à l’état du message. Relisez sa chronologie.',
  demo_mode_capture_only: 'Action désactivée en mode démo.',
  kulamail_not_ready: 'Activez une connexion KulaMail et testez cet expéditeur avant de choisir ce transport. Rien n’a été enregistré.',
  kulamail_space_already_connected: 'Cet espace est déjà connecté.',
  kulamail_test_space_refused: 'Un espace de test ne remet aucun message aux clients. Utilisez un espace de production.',
  webhook_repair_running: 'Une création ou une réparation du webhook est déjà en cours. Réessayez dans quelques minutes.',
  connection_retired: 'Cette connexion a été retirée.',
  webhook_address_in_use: 'Cette connexion a déjà un webhook sous une autre adresse publique.',
  connection_changed: 'La connexion a été modifiée entre-temps. Relisez-la avant de continuer.',
  connection_not_tested: 'Envoyez un test accepté avant d’activer la connexion.',
  connection_in_use: 'Une boutique utilise encore cette connexion. Choisissez d’abord un autre transport.',
  sender_not_tested: 'Testez chaque expéditeur déjà utilisé avec KulaMail avant d’activer cette connexion.',
  test_mode_not_confirmed: 'Confirmez l’usage d’un espace de test.',
  test_recipient_required: 'Indiquez une boîte de réception que vous contrôlez.',
  send_key_required: 'Enregistrez d’abord une clé d’envoi.',
  invalid_kulamail_key: 'Cette valeur n’est pas une clé KulaMail. Elle commence par « ml_ ».',
  invalid_webhook_secret: 'Cette valeur n’est pas un secret de webhook. Elle commence par « whsec_ ».',
  invalid_callback_origin: 'Indiquez l’adresse publique en https:// de votre boutique.',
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
  privacy_export_required_first: 'La personne doit d’abord recevoir sa copie : préparez l’export, puis attendez son téléchargement ou la remise du message qui l’annonce. Si l’adresse ne fonctionne pas, saisissez une nouvelle demande avec une autre adresse.',
  invalid_handoff_date: 'Indiquez la date et l’heure réelles de la remise, entre la rédaction de l’avis et maintenant.',
  privacy_export_exists: 'Un export encore valable existe déjà pour cette demande.',
  privacy_request_incomplete: 'Toutes les demandes doivent être exécutées avant une clôture « satisfaite ».',
  privacy_global_grant_required: 'Cette action exige une habilitation RGPD sur toutes les boutiques.',
  privacy_grant_exists: 'Cette personne dispose déjà d’une habilitation active.',
  privacy_link_unavailable: 'Ce lien n’est plus valable.',
  privacy_archive_scope_required: 'Plusieurs commandes portent ce numéro. Choisissez leur canal.',
  privacy_intake_store_required: 'Choisis une boutique pour cette demande.',
  validation_failed:
    'Certains champs sont incomplets ou invalides. Vérifiez les valeurs saisies (prix, poids, codes).',
  sales_rule_priority_conflict:
    'Une autre règle active de ce canal utilise déjà cette priorité.',
  sales_rule_changed:
    'Cette règle a été modifiée entre-temps. Rechargez la fiche avant d’enregistrer.',
  sales_rule_publication_changed:
    'Ce que cette règle publierait a changé depuis la vérification de sa portée. Vérifiez-la à nouveau avant d’enregistrer : rien n’a été publié.',
  sales_rule_in_use:
    'Cette règle a déjà été utilisée sur une commande : elle ne peut pas être supprimée, seulement désactivée.',
  coupon_code_exists: 'Ce code promo existe déjà sur ce canal.',
  coupon_code_already_exists: 'Ce code promo existe déjà sur ce canal.',
  export_busy: 'Un autre export CSV est en cours. Réessayez dans quelques secondes.',
  invalid_media: 'Image non prise en charge ou trop volumineuse (JPEG, PNG ou WebP, 10 Mo max).',
  media_too_large: 'Image trop volumineuse (10 Mo maximum).',
  home_content_conflict: "La page d'accueil a été enregistrée par une autre personne. Rechargez-la avant de continuer.",
  invalid_internal_link: 'Choisissez une page en ligne de cette boutique : /c/…, /p/… ou une page publiée.',
  unknown_home_media: "Une image n'existe plus sur le serveur. Envoyez-la de nouveau.",
  product_link_requires_listed_product: 'Une variante ne peut pas être associée : choisissez son produit principal.',
  insufficient_role: 'Votre rôle ne permet pas cette action.',
  search_synonym_exists: 'Ce synonyme existe déjà pour cette boutique.',
  search_stop_word_exists: 'Ce mot vide existe déjà pour cette boutique.',
  invalid_search_vocabulary:
    'Vérifiez les termes : 64 caractères au plus chacun, 20 termes par synonyme, 500 synonymes et 500 mots vides par boutique.',
  unknown_action: 'Action inconnue.',
  invalid_seller_info: 'Vérifiez les informations légales saisies (SIREN, SIRET, pays ou adresse e-mail).',
  terms_managed_by_deployment: 'Conditions gérées par la configuration du serveur : la publication est refusée.',
  terms_mediator_not_configured: 'Le médiateur de la consommation n’est pas configuré sur ce serveur.',
  contract_document_version_reused:
    'Ce libellé de version existe déjà avec un texte différent. Choisissez un nouveau libellé.',
  cms_publish_conflict:
    'La page a été publiée ou modifiée dans une autre session. Rechargez la page avant de publier.',
  cms_version_already_published: 'Cette version est déjà publiée et ne peut plus être modifiée.',
  terms_publication_requires_terms_screen:
    'Les conditions générales de vente se publient depuis l’écran Conditions générales de vente.',
  invalid_cms_content: 'Le contenu de la page est invalide (titre, texte ou longueurs autorisées).',
  route_path_already_in_use: 'Cette adresse est déjà utilisée par une autre page ou route.',
  // P1.4h — carrier shipping labels (spec §6, §8). A 409 body may arrive as a Blob on blob
  // downloads; `adminBlobProblemCode` reads it before these messages are applied.
  label_not_supported: 'Ce transporteur ne prend pas en charge les étiquettes.',
  label_already_exists:
    "Une étiquette est déjà demandée, créée ou incertaine pour cette expédition. Actualisez la page pour suivre son état.",
  label_not_ready:
    "L’étiquette n’est pas encore prête. Patientez quelques secondes, puis réessayez le téléchargement.",
  label_file_deleted:
    "Le fichier de cette étiquette a été supprimé (conservation, effacement ou annulation) : il ne peut plus être téléchargé. Le numéro de colis reste conservé.",
  label_integrity_failed:
    "Le fichier de l’étiquette a été altéré (empreinte différente) : le téléchargement est refusé. Annulez l’étiquette puis demandez-en une nouvelle.",
  shipment_not_labelable:
    "Cette expédition ne permet plus de générer une étiquette (annulée, livrée ou retournée).",
  shipment_not_physical:
    "Cette expédition ne contient aucun article physique : aucune étiquette n’est possible.",
  label_configuration_incomplete:
    "La configuration d’étiquette du transporteur est incomplète. Les identifiants d’étiquette sont des variables d’environnement du serveur : seul l’administrateur du serveur peut les définir. L’adresse d’expédition et le code produit se règlent dans Livraison › réglages du transporteur.",
  label_cancel_refused:
    "Le transporteur a refusé d’annuler la lettre de transport. Vérifiez l’état du colis sur son portail.",
  label_cancel_unsupported:
    "Ce transporteur ne propose pas d’annulation automatique : annulez la lettre de transport sur son portail, puis confirmez l’annulation ici.",
  label_cancel_uncertain:
    "L’annulation n’a pas pu être confirmée auprès du transporteur. Vérifiez sur le portail du transporteur si la lettre de transport est annulée, puis confirmez la réconciliation.",
  label_void_not_allowed:
    "Cette étiquette ne peut plus être annulée : une autre tentative a été affichée ou son état a changé entre-temps. Rechargez la page et confirmez à nouveau l’annulation.",
  label_retry_not_allowed:
    "Cette étiquette ne peut plus être relancée : une autre tentative a été affichée ou elle n’est plus incertaine. Rechargez la page et confirmez à nouveau la relance.",
  confirmation_required: 'Confirmez explicitement l’action avant de continuer.',
  label_file_delete_failed:
    "Le fichier de l’étiquette n’a pas pu être supprimé : aucune modification n’a été enregistrée. Réessayez dans un instant.",
  label_carrier_unavailable:
    "Le transporteur est momentanément indisponible : l’étiquette n’a pas pu être confirmée. Vérifiez le portail du transporteur avant de relancer.",
  label_storage_unavailable:
    "Le stockage privé des étiquettes est indisponible pour le moment. Réessayez plus tard.",
  erasure_label_files_pending:
    "L’effacement a bien été exécuté, mais un ou plusieurs fichiers d’étiquette n’ont pas pu être supprimés. Relancez l’action ou attendez le nettoyage automatique.",
  shipment_changed:
    "L’expédition a été modifiée entre-temps. Actualisez la page avant de réessayer.",
  label_changed:
    "L’étiquette a été modifiée entre-temps. Actualisez la page avant de réessayer.",
  invalid_shipping_address_snapshot:
    "L’adresse d’expédition enregistrée sur l’expédition est illisible. Vérifiez l’adresse de la commande avant de générer une étiquette.",
  label_tracking_locked:
    "Ce numéro de suivi a été ajouté par une étiquette : il ne peut pas être supprimé manuellement. Annulez l’étiquette pour le retirer.",
};

/**
 * Translate a backend RFC 9457 error into French business wording without ever surfacing raw
 * English `detail` strings or storage field names (AGENTS.md §3.7, README §8).
 */
/**
 * First server message for one field of a `422 validation_failed` problem, when the API wrote it
 * for the merchant (French); `null` otherwise.
 */
export function adminFieldError(error: unknown, field: string): string | null {
  const errors = error instanceof HttpErrorResponse ? error.error?.errors : null;
  const messages: unknown = errors && typeof errors === 'object' ? (errors as Record<string, unknown>)[field] : null;
  return Array.isArray(messages) && typeof messages[0] === 'string' ? messages[0] : null;
}

export function translateAdminApiError(error: unknown, fallback: string): string {
  const code = adminProblemCode(error);
  if (code && Object.prototype.hasOwnProperty.call(PROBLEM_MESSAGES, code)) {
    return PROBLEM_MESSAGES[code];
  }
  return fallback;
}

/** French wording for an RFC 9457 `urn:gelyan:error:<code>`, when only the code is known. */
export function translateAdminProblemCode(code: string | null | undefined, fallback: string): string {
  return code && Object.prototype.hasOwnProperty.call(PROBLEM_MESSAGES, code)
    ? PROBLEM_MESSAGES[code]
    : fallback;
}

/**
 * Problem code of an HTTP error whose body may have been read as a `Blob` (blob downloads such as
 * label PDFs turn the `application/problem+json` body into a `Blob`, so `error.error.type` is not
 * directly readable).
 */
export async function adminBlobProblemCode(error: unknown): Promise<string | null> {
  if (!(error instanceof HttpErrorResponse)) return null;
  if (error.error instanceof Blob) {
    try {
      const body: unknown = JSON.parse(await error.error.text());
      const type =
        body && typeof body === 'object' ? (body as { type?: unknown }).type : null;
      const prefix = 'urn:gelyan:error:';
      return typeof type === 'string' && type.startsWith(prefix) ? type.slice(prefix.length) : null;
    } catch {
      return null;
    }
  }
  return adminProblemCode(error);
}

export function formatAdminApiError(err: unknown, fallback: string): string {
  return translateAdminApiError(err, fallback);
}
