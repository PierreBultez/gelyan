//! OpenAPI DTOs for carrier shipping labels (P1.4h, `docs/specs/pickup-point-carriers.md §6`).

use gelyan_core::{
    BulkLabelOutcome, LabelRecipientPreview, LabelStatus, LabelVoidMode, ShipmentLabelRecord,
};
use gelyan_ext::{
    LabelFailureReason, LabelFormat, LabelPickupPoint, LabelReadiness, LabelReadinessStatus,
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::dto::format_rfc3339;

/// Label format as exposed in the Admin API (`a4`, `a5`, `10x15`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ShipmentLabelFormatDto {
    #[serde(rename = "a4")]
    A4,
    #[serde(rename = "a5")]
    A5,
    #[serde(rename = "10x15")]
    TenByFifteen,
}

impl From<LabelFormat> for ShipmentLabelFormatDto {
    fn from(format: LabelFormat) -> Self {
        match format {
            LabelFormat::A4 => Self::A4,
            LabelFormat::A5 => Self::A5,
            LabelFormat::TenByFifteen => Self::TenByFifteen,
        }
    }
}

/// Label state machine exposed to the Admin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ShipmentLabelStatusDto {
    Requested,
    Created,
    Failed,
    Uncertain,
    Voided,
}

impl From<LabelStatus> for ShipmentLabelStatusDto {
    fn from(status: LabelStatus) -> Self {
        match status {
            LabelStatus::Requested => Self::Requested,
            LabelStatus::Created => Self::Created,
            LabelStatus::Failed => Self::Failed,
            LabelStatus::Uncertain => Self::Uncertain,
            LabelStatus::Voided => Self::Voided,
        }
    }
}

/// How a label is cancelled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum VoidLabelModeDto {
    /// Published carrier cancellation service (`TrackingServiceWS.cancelSkybill`).
    Carrier,
    /// Operator confirms the letter of transport was cancelled on the carrier portal.
    Portal,
}

impl From<VoidLabelModeDto> for LabelVoidMode {
    fn from(mode: VoidLabelModeDto) -> Self {
        match mode {
            VoidLabelModeDto::Carrier => Self::Carrier,
            VoidLabelModeDto::Portal => Self::Portal,
        }
    }
}

/// One label of a shipment, with the operator audit trail and live-file state.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminShipmentLabelDto {
    pub id: Uuid,
    pub shipment_id: Uuid,
    pub carrier_code: String,
    pub status: ShipmentLabelStatusDto,
    pub weight_grams: i64,
    /// Carrier-side reference derived from the label id (`OrderNo` / `shipperRef`); shown for an
    /// uncertain label so the operator can check it on the carrier portal.
    pub carrier_reference: String,
    pub parcel_number: Option<String>,
    /// SHA-256 of the private label file; kept after the file is deleted so integrity and history
    /// remain checkable.
    pub label_sha256: Option<String>,
    pub label_format: Option<ShipmentLabelFormatDto>,
    /// Sanitized failure category (never carrier text).
    pub failure_category: Option<String>,
    /// French explanation of `failure_category`, ready to display.
    pub failure_message: Option<String>,
    pub attempts: i32,
    pub attempt_started_at: Option<String>,
    pub attempt_finished_at: Option<String>,
    /// Stable opaque version of the attempt shown; echo it in retry/void requests so a stale
    /// confirmation can never apply to another attempt (P14H-016).
    pub attempt_version: String,
    pub requested_by_admin_id: Uuid,
    pub requested_by_admin_name: Option<String>,
    /// Last explicit operator retry (audit), if any.
    pub operator_retry_at: Option<String>,
    pub operator_retry_by_admin_id: Option<Uuid>,
    pub operator_retry_by_admin_name: Option<String>,
    pub operator_retry_reason: Option<String>,
    pub voided_at: Option<String>,
    pub voided_by_admin_id: Option<Uuid>,
    pub voided_by_admin_name: Option<String>,
    pub void_mode: Option<String>,
    pub void_reason: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    /// When the private file was deleted (retention, erasure or void); the parcel number and digest
    /// stay on the record.
    pub file_deleted_at: Option<String>,
    /// `true` only while the created label's file is present and downloadable.
    pub file_available: bool,
    /// Latest `shipping.create_label` job status (`pending`, `processing`, `completed`, `dead`).
    pub job_status: Option<String>,
    pub job_attempts: Option<i32>,
    /// Carrier portal URL: opened to verify an uncertain label, and offered when a created label
    /// must be cancelled on the portal (Mondial Relay has no published cancellation service).
    pub portal_url: Option<String>,
    /// The current Admin may retry this label now: uncertain label, label permission, shipment
    /// still labelable and carrier label configuration ready (P14H-023). The portal link stays
    /// available even when retrying is refused.
    pub retry_allowed: bool,
    /// The current Admin may void this label (created/uncertain + label permission).
    pub void_allowed: bool,
    /// The current Admin may download the file (created + file available + label permission).
    pub download_allowed: bool,
}

/// French explanation of a sanitized label failure category (`docs/specs/pickup-point-carriers.md §6`).
#[must_use]
pub fn label_failure_message_fr(code: &str) -> String {
    match LabelFailureReason::from_code(code) {
        Some(LabelFailureReason::NotSupported) => {
            "Ce transporteur ne prend pas en charge les étiquettes.".to_owned()
        }
        Some(LabelFailureReason::CancelNotSupported) => {
            "Ce transporteur ne propose pas d’annulation automatique : annulez la lettre de transport sur son portail."
                .to_owned()
        }
        Some(LabelFailureReason::WeightAboveLimit) => {
            "Le poids du colis dépasse la limite du transporteur.".to_owned()
        }
        Some(LabelFailureReason::PickupPointClosed) => {
            "Le point relais ne peut pas recevoir ce colis (fermé ou indisponible).".to_owned()
        }
        Some(LabelFailureReason::PickupPointUnknown) => {
            "Le point relais est inconnu ou ne correspond plus à cette expédition.".to_owned()
        }
        Some(LabelFailureReason::InvalidRecipient) => {
            "Les informations du destinataire sont incomplètes ou refusées par le transporteur."
                .to_owned()
        }
        Some(LabelFailureReason::InvalidSender) => {
            "L’adresse d’expédition est incomplète ou refusée par le transporteur.".to_owned()
        }
        Some(LabelFailureReason::InvalidRequest) => {
            "La demande d’étiquette est invalide pour ce transporteur.".to_owned()
        }
        Some(LabelFailureReason::ShipmentNotLabelable) => {
            "Cette expédition n’est plus éligible à une étiquette (annulée, livrée ou retournée)."
                .to_owned()
        }
        Some(LabelFailureReason::CredentialsRefused) => {
            "Le transporteur refuse les identifiants d’étiquette configurés sur le serveur."
                .to_owned()
        }
        Some(LabelFailureReason::ProductRefused) => {
            "Le transporteur refuse le code produit de votre contrat.".to_owned()
        }
        Some(LabelFailureReason::ContractRefused) => {
            "Le transporteur refuse le contrat ou les paramètres de votre compte.".to_owned()
        }
        Some(LabelFailureReason::QuotaExceeded) => {
            "Le quota du transporteur est atteint. Réessayez plus tard.".to_owned()
        }
        Some(LabelFailureReason::CarrierRefused) => {
            "Le transporteur a refusé l’étiquette. Vérifiez le poids, le point relais et les informations du destinataire."
                .to_owned()
        }
        Some(LabelFailureReason::CarrierUnavailable) => {
            "Le transporteur est momentanément indisponible : l’étiquette n’a pas pu être confirmée."
                .to_owned()
        }
        Some(LabelFailureReason::InvalidResponse) => {
            "La réponse du transporteur est illisible ou incomplète.".to_owned()
        }
        Some(LabelFailureReason::InvalidPdf) => {
            "L’étiquette renvoyée par le transporteur est invalide.".to_owned()
        }
        Some(LabelFailureReason::StorageError) => {
            "Le fichier d’étiquette n’a pas pu être enregistré.".to_owned()
        }
        Some(LabelFailureReason::Interrupted) => {
            "La génération a été interrompue. Vérifiez la référence sur le portail du transporteur avant de relancer."
                .to_owned()
        }
        Some(LabelFailureReason::Unknown) | None => {
            "Erreur inconnue lors de la génération de l’étiquette.".to_owned()
        }
    }
}

impl AdminShipmentLabelDto {
    /// Map a label row to its Admin projection. `can_manage` is the « Expéditions — étiquettes »
    /// permission of the current Admin; `portal_url` comes from the carrier crate.
    #[must_use]
    pub fn from_record(
        record: &ShipmentLabelRecord,
        can_manage: bool,
        portal_url: Option<&str>,
    ) -> Self {
        let failure_message = record
            .failure_category
            .as_deref()
            .map(label_failure_message_fr);
        let file_available = record.has_live_file();
        let portal_url = match record.status {
            LabelStatus::Created | LabelStatus::Uncertain => portal_url.map(str::to_owned),
            _ => None,
        };
        Self {
            id: record.id,
            shipment_id: record.shipment_id,
            carrier_code: record.carrier_code.clone(),
            status: record.status.into(),
            weight_grams: record.weight_grams,
            carrier_reference: record.carrier_reference.clone(),
            parcel_number: record.parcel_number.clone(),
            label_sha256: record.label_sha256.clone(),
            label_format: record.label_format.map(Into::into),
            failure_category: record.failure_category.clone(),
            failure_message,
            attempts: record.attempts,
            attempt_started_at: record.attempt_started_at.map(format_rfc3339),
            attempt_finished_at: record.attempt_finished_at.map(format_rfc3339),
            attempt_version: record.attempt_version(),
            requested_by_admin_id: record.requested_by_admin_id,
            requested_by_admin_name: record.requested_by_admin_name.clone(),
            operator_retry_at: record.operator_retry_at.map(format_rfc3339),
            operator_retry_by_admin_id: record.operator_retry_by_admin_id,
            operator_retry_by_admin_name: record.operator_retry_by_admin_name.clone(),
            operator_retry_reason: record.operator_retry_reason.clone(),
            voided_at: record.voided_at.map(format_rfc3339),
            voided_by_admin_id: record.voided_by_admin_id,
            voided_by_admin_name: record.voided_by_admin_name.clone(),
            void_mode: record.void_mode.clone(),
            void_reason: record.void_reason.clone(),
            created_at: format_rfc3339(record.created_at),
            updated_at: format_rfc3339(record.updated_at),
            file_deleted_at: record.file_deleted_at.map(format_rfc3339),
            file_available,
            job_status: record.job_status.clone(),
            job_attempts: record.job_attempts,
            portal_url,
            retry_allowed: can_manage && record.status == LabelStatus::Uncertain,
            void_allowed: can_manage
                && matches!(record.status, LabelStatus::Created | LabelStatus::Uncertain),
            download_allowed: can_manage && file_available,
        }
    }

    /// Apply the effective retry permission computed from the shipment status and the carrier's
    /// label readiness (P14H-023); the label row alone cannot tell whether a retry would succeed.
    #[must_use]
    pub fn with_retry_allowed(mut self, retry_allowed: bool) -> Self {
        self.retry_allowed = retry_allowed;
        self
    }
}

/// Effective retry permission of one label, matching what the retry endpoint enforces
/// (`retry_shipment_label`): the permission, an `uncertain` label, a shipment that still accepts a
/// label, a label-capable carrier whose configuration is ready (P14H-023).
#[must_use]
pub fn label_retry_allowed(
    record: &ShipmentLabelRecord,
    can_manage: bool,
    shipment_labelable: bool,
    supported: bool,
    readiness: &LabelReadiness,
) -> bool {
    can_manage
        && record.status == LabelStatus::Uncertain
        && shipment_labelable
        && supported
        && readiness.is_ready()
}

/// Label readiness of a shipment's carrier, scoped to that shipment's channel and store.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminLabelCapabilityDto {
    /// The carrier crate implements labels.
    pub supported: bool,
    /// Labels can be generated right now (credentials, sender and contract settings are complete,
    /// or demo mode produces a local synthetic label).
    pub ready: bool,
    /// `ready`, `demo`, `not_supported`, `missing_credentials`, `invalid_credentials`,
    /// `missing_sender`, `invalid_sender`, `missing_product_code`, `invalid_product_code` or
    /// `unavailable`.
    pub status: String,
    /// French explanation of `status`.
    pub message: String,
    pub format: Option<ShipmentLabelFormatDto>,
    pub credentials_present: bool,
    pub sender_configured: bool,
    pub product_code_configured: bool,
    pub demo: bool,
    /// A published carrier cancellation service is available.
    pub supports_cancellation: bool,
    /// The current Admin may request a label for this shipment.
    pub can_generate: bool,
    /// Why the button is hidden when `can_generate` is false.
    pub generate_blocked_reason: Option<String>,
}

/// French readiness message for a label readiness status.
#[must_use]
pub fn label_readiness_message_fr(
    status: LabelReadinessStatus,
    carrier_code: &str,
) -> &'static str {
    match status {
        LabelReadinessStatus::NotSupported => {
            "Ce transporteur ne prend pas en charge les étiquettes."
        }
        LabelReadinessStatus::Ready => {
            "Identifiants et adresse d’expédition configurés : l’étiquette peut être générée."
        }
        LabelReadinessStatus::Demo => {
            "Mode démo : une étiquette synthétique « DÉMO » est produite localement, sans appel au transporteur."
        }
        LabelReadinessStatus::MissingCredentials => {
            "Identifiants d’étiquette absents : ils sont définis côté serveur par l’administrateur du serveur (variables d’environnement)."
        }
        LabelReadinessStatus::InvalidCredentials => {
            "Identifiants d’étiquette invalides : demandez à l’administrateur du serveur de vérifier les variables d’environnement."
        }
        LabelReadinessStatus::MissingSender => {
            "Adresse d’expédition incomplète : renseignez l’expéditeur dans Livraison › réglages du transporteur, puis enregistrez."
        }
        LabelReadinessStatus::InvalidSender => {
            "Adresse d’expédition invalide : vérifiez les champs de l’expéditeur dans Livraison › réglages du transporteur."
        }
        LabelReadinessStatus::MissingProductCode => match carrier_code {
            "chronopost" => {
                "Code produit Chronopost manquant : renseignez-le dans Livraison › réglages du transporteur."
            }
            _ => "Code produit du contrat manquant dans Livraison › réglages du transporteur.",
        },
        LabelReadinessStatus::InvalidProductCode => match carrier_code {
            "chronopost" => {
                "Code produit Chronopost invalide : vérifiez votre contrat dans Livraison › réglages du transporteur."
            }
            _ => "Code produit du contrat invalide dans Livraison › réglages du transporteur.",
        },
        LabelReadinessStatus::Unavailable => {
            "La configuration d’étiquette du transporteur est illisible pour le moment."
        }
    }
}

/// Readiness code in the same snake_case vocabulary as the carrier crate.
#[must_use]
pub fn label_readiness_code(status: LabelReadinessStatus) -> &'static str {
    match status {
        LabelReadinessStatus::NotSupported => "not_supported",
        LabelReadinessStatus::Ready => "ready",
        LabelReadinessStatus::Demo => "demo",
        LabelReadinessStatus::MissingCredentials => "missing_credentials",
        LabelReadinessStatus::InvalidCredentials => "invalid_credentials",
        LabelReadinessStatus::MissingSender => "missing_sender",
        LabelReadinessStatus::InvalidSender => "invalid_sender",
        LabelReadinessStatus::MissingProductCode => "missing_product_code",
        LabelReadinessStatus::InvalidProductCode => "invalid_product_code",
        LabelReadinessStatus::Unavailable => "unavailable",
    }
}

impl AdminLabelCapabilityDto {
    /// Build the capability of a shipment from its carrier readiness.
    #[must_use]
    pub fn from_readiness(
        carrier_code: &str,
        supported: bool,
        supports_cancellation: bool,
        readiness: &LabelReadiness,
        can_manage: bool,
        shipment_status: &str,
        has_active_label: bool,
    ) -> Self {
        let status = if !supported {
            LabelReadinessStatus::NotSupported
        } else {
            readiness.status
        };
        let ready = supported && readiness.is_ready();
        let mut blocked = None;
        if !can_manage {
            blocked = Some(
                "Votre rôle ne permet pas de générer une étiquette (permission « Expéditions — étiquettes » requise)."
                    .to_owned(),
            );
        } else if !supported {
            blocked = Some("Ce transporteur ne prend pas en charge les étiquettes.".to_owned());
        } else if !ready {
            blocked = Some(label_readiness_message_fr(status, carrier_code).to_owned());
        } else if !matches!(shipment_status, "created" | "shipped" | "in_transit") {
            blocked = Some(
                "Cette expédition est annulée, livrée ou retournée : aucune étiquette ne peut être générée."
                    .to_owned(),
            );
        } else if has_active_label {
            blocked = Some(
                "Une étiquette est déjà demandée, créée ou incertaine pour cette expédition."
                    .to_owned(),
            );
        }
        Self {
            supported,
            ready,
            status: label_readiness_code(status).to_owned(),
            message: label_readiness_message_fr(status, carrier_code).to_owned(),
            format: readiness.format.map(Into::into),
            credentials_present: readiness.credentials_present,
            sender_configured: readiness.sender_configured,
            product_code_configured: readiness.product_code_configured,
            demo: status == LabelReadinessStatus::Demo,
            supports_cancellation,
            can_generate: can_manage && ready && blocked.is_none(),
            generate_blocked_reason: blocked,
        }
    }

    /// Fallback capability used when a shipment has just been mutated (created or transitioned)
    /// but its label projection could not be read (P14H-035). The shipment detail itself is valid;
    /// no label action is offered and the Admin is invited to reload for the full projection.
    #[must_use]
    pub fn unavailable_after_mutation() -> Self {
        const MESSAGE: &str = "Les informations d’étiquettes sont momentanément indisponibles. Rechargez la page pour les afficher.";
        Self {
            supported: true,
            ready: false,
            status: "unavailable".to_owned(),
            message: MESSAGE.to_owned(),
            format: None,
            credentials_present: false,
            sender_configured: false,
            product_code_configured: false,
            demo: false,
            supports_cancellation: false,
            can_generate: false,
            generate_blocked_reason: Some(MESSAGE.to_owned()),
        }
    }
}

/// Frozen pick-up point shown in the label dialog.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminLabelPickupPointDto {
    pub point_id: String,
    pub name: String,
    pub street_lines: Vec<String>,
    pub postcode: String,
    pub city: String,
    pub country_code: String,
}

impl From<LabelPickupPoint> for AdminLabelPickupPointDto {
    fn from(point: LabelPickupPoint) -> Self {
        Self {
            point_id: point.point_id,
            name: point.name,
            street_lines: point.street_lines,
            postcode: point.postcode,
            city: point.city,
            country_code: point.country_code,
        }
    }
}

/// Recipient of a label, masked server-side for roles without the customer-data permission.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminLabelRecipientDto {
    /// `true` when the current Admin lacks the customer-data permission; address, phone and e-mail
    /// are then omitted.
    pub masked: bool,
    pub name: String,
    pub street_lines: Vec<String>,
    pub postcode: Option<String>,
    pub city: Option<String>,
    pub country_code: Option<String>,
    pub phone: Option<String>,
    pub email: Option<String>,
    /// Public pick-up point address (not customer data) when the shipment is a relay delivery.
    pub pickup_point: Option<AdminLabelPickupPointDto>,
}

impl AdminLabelRecipientDto {
    /// Build the preview, masking personal data when `can_see_customer_data` is false.
    #[must_use]
    pub fn from_preview(preview: &LabelRecipientPreview, can_see_customer_data: bool) -> Self {
        let pickup_point = preview.pickup_point.clone().map(Into::into);
        if !can_see_customer_data {
            return Self {
                masked: true,
                name: "Client protégé".to_owned(),
                street_lines: Vec::new(),
                postcode: None,
                city: None,
                country_code: None,
                phone: None,
                email: None,
                pickup_point,
            };
        }
        Self {
            masked: false,
            name: format!("{} {}", preview.first_name.trim(), preview.last_name.trim())
                .trim()
                .to_owned(),
            street_lines: preview.street_lines.clone(),
            postcode: Some(preview.postcode.clone()),
            city: Some(preview.city.clone()),
            country_code: Some(preview.country_code.clone()),
            phone: preview.phone.clone(),
            email: preview.email.clone(),
            pickup_point,
        }
    }
}

/// Request body of `POST /api/admin/v1/shipments/{id}/labels`.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateShipmentLabelRequestDto {
    /// Confirmed parcel weight in grams (1..=30 000); the Admin prefills it from the shipment items.
    pub weight_grams: i64,
}

/// Request body of `POST /api/admin/v1/shipment-labels/{id}/retry`.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct RetryShipmentLabelRequestDto {
    /// Explicit confirmation that a second carrier call may create another parcel.
    pub confirm: bool,
    /// Optional operator note, stored with the retry audit trail.
    #[schema(max_length = 500)]
    pub reason: Option<String>,
    /// Attempt version displayed to the operator (`AdminShipmentLabelDto.attempt_version`).
    /// Missing, empty or stale values are refused with `409 label_retry_not_allowed`.
    #[serde(default)]
    pub attempt_version: String,
}

/// Request body of `POST /api/admin/v1/shipment-labels/{id}/void`.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct VoidShipmentLabelRequestDto {
    pub mode: VoidLabelModeDto,
    /// Explicit confirmation of the cancellation.
    pub confirm: bool,
    /// Optional operator note, stored with the void audit trail.
    #[schema(max_length = 500)]
    pub reason: Option<String>,
    /// Attempt version displayed to the operator (`AdminShipmentLabelDto.attempt_version`).
    /// Missing, empty or stale values are refused with `409 label_void_not_allowed`.
    #[serde(default)]
    pub attempt_version: String,
}

/// One line of the bulk label generation report.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct BulkLabelOutcomeDto {
    pub order_id: Uuid,
    pub shipment_id: Option<Uuid>,
    pub shipment_number: Option<String>,
    pub carrier_code: Option<String>,
    /// `requested`, `rejected`, `already_exists` or `not_supported`.
    pub status: String,
    pub label_id: Option<Uuid>,
    pub message: Option<String>,
}

impl From<BulkLabelOutcome> for BulkLabelOutcomeDto {
    fn from(outcome: BulkLabelOutcome) -> Self {
        Self {
            order_id: outcome.order_id,
            shipment_id: outcome.shipment_id,
            shipment_number: outcome.shipment_number,
            carrier_code: outcome.carrier_code,
            status: outcome.status,
            label_id: outcome.label_id,
            message: outcome.message,
        }
    }
}

/// Request body of `POST /api/admin/v1/orders/labels`.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct BulkOrderLabelsRequestDto {
    /// Selected orders; one label and one job are requested per eligible shipment.
    #[schema(min_items = 1, max_items = 100)]
    pub order_ids: Vec<Uuid>,
}

/// Bulk generation report (one entry per shipment, or one `rejected` entry per order without any
/// shipment).
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct BulkOrderLabelsResponseDto {
    pub outcomes: Vec<BulkLabelOutcomeDto>,
}

/// Label readiness of one carrier for the settings page.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminLabelCarrierStatusDto {
    pub carrier_code: String,
    pub carrier_title: String,
    pub config_module_id: Option<String>,
    pub supported: bool,
    pub ready: bool,
    pub demo: bool,
    /// `ready`, `demo`, `not_supported`, `missing_credentials`, …
    pub status: String,
    pub message: String,
    pub format: Option<ShipmentLabelFormatDto>,
    /// Presence only, never a credential value.
    pub credentials_present: bool,
    pub sender_configured: bool,
    pub product_code_configured: bool,
    pub supports_cancellation: bool,
}

/// Readiness of every registered carrier for labels.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminLabelCarriersStatusResponseDto {
    pub carriers: Vec<AdminLabelCarrierStatusDto>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(status: LabelStatus) -> ShipmentLabelRecord {
        ShipmentLabelRecord {
            id: Uuid::nil(),
            shipment_id: Uuid::nil(),
            carrier_code: "mondial_relay".to_owned(),
            status,
            weight_grams: 1_000,
            carrier_reference: "REF-1".to_owned(),
            parcel_number: None,
            label_storage_key: None,
            label_sha256: None,
            label_format: None,
            failure_category: None,
            generation: 0,
            attempts: 1,
            attempt_started_at: None,
            attempt_finished_at: None,
            requested_by_admin_id: Uuid::nil(),
            requested_by_admin_name: None,
            operator_retry_at: None,
            operator_retry_by_admin_id: None,
            operator_retry_by_admin_name: None,
            operator_retry_reason: None,
            voided_at: None,
            voided_by_admin_id: None,
            voided_by_admin_name: None,
            void_mode: None,
            void_reason: None,
            created_at: time::OffsetDateTime::UNIX_EPOCH,
            updated_at: time::OffsetDateTime::UNIX_EPOCH,
            file_deleted_at: None,
            job_status: None,
            job_attempts: None,
        }
    }

    fn readiness(status: LabelReadinessStatus) -> LabelReadiness {
        LabelReadiness {
            status,
            format: None,
            product_code_configured: false,
            credentials_present: false,
            sender_configured: false,
        }
    }

    #[test]
    fn retry_allowed_matches_role_label_shipment_status_and_readiness() {
        let uncertain = record(LabelStatus::Uncertain);
        let ready = readiness(LabelReadinessStatus::Ready);
        assert!(label_retry_allowed(&uncertain, true, true, true, &ready));
        // Demo mode produces a synthetic label locally: the retry endpoint accepts it.
        assert!(label_retry_allowed(
            &uncertain,
            true,
            true,
            true,
            &readiness(LabelReadinessStatus::Demo)
        ));
        // Operator without the label permission.
        assert!(!label_retry_allowed(&uncertain, false, true, true, &ready));
        // Terminal shipment (delivered, returned, canceled).
        assert!(!label_retry_allowed(&uncertain, true, false, true, &ready));
        // Carrier without label support.
        assert!(!label_retry_allowed(&uncertain, true, true, false, &ready));
        // Any other label state is not retryable.
        for status in [
            LabelStatus::Requested,
            LabelStatus::Created,
            LabelStatus::Failed,
            LabelStatus::Voided,
        ] {
            assert!(!label_retry_allowed(
                &record(status),
                true,
                true,
                true,
                &ready
            ));
        }
        // Configuration not ready: missing/invalid credentials, sender or product code.
        for status in [
            LabelReadinessStatus::NotSupported,
            LabelReadinessStatus::MissingCredentials,
            LabelReadinessStatus::InvalidCredentials,
            LabelReadinessStatus::MissingSender,
            LabelReadinessStatus::InvalidSender,
            LabelReadinessStatus::MissingProductCode,
            LabelReadinessStatus::InvalidProductCode,
            LabelReadinessStatus::Unavailable,
        ] {
            assert!(
                !label_retry_allowed(&uncertain, true, true, true, &readiness(status)),
                "{status:?}"
            );
        }
    }

    #[test]
    fn with_retry_allowed_restricts_only_the_retry_flag() {
        let projected = AdminShipmentLabelDto::from_record(
            &record(LabelStatus::Uncertain),
            true,
            Some("https://portal.example.test"),
        );
        assert!(projected.retry_allowed);
        let restricted = projected.clone().with_retry_allowed(false);
        assert!(!restricted.retry_allowed);
        assert_eq!(restricted.void_allowed, projected.void_allowed);
        assert_eq!(restricted.download_allowed, projected.download_allowed);
        assert_eq!(restricted.portal_url, projected.portal_url);
    }

    #[test]
    fn attempt_version_is_stable_and_bound_to_the_displayed_attempt() {
        let mut uncertain = record(LabelStatus::Uncertain);
        uncertain.attempt_started_at = Some(time::macros::datetime!(2026-06-01 10:00:00 UTC));
        let projected = AdminShipmentLabelDto::from_record(&uncertain, true, None);
        assert_eq!(projected.attempt_version, uncertain.attempt_version());
        assert!(
            projected.attempt_version.starts_with("0:1:"),
            "{}",
            projected.attempt_version
        );
        assert_ne!(
            projected.attempt_version, "0:1:0",
            "a started attempt carries its start time"
        );

        // Any change of generation, attempt count or start instant yields a different token.
        let mut next_generation = uncertain.clone();
        next_generation.generation += 1;
        assert_ne!(next_generation.attempt_version(), projected.attempt_version);
        let mut next_attempt = uncertain.clone();
        next_attempt.attempts += 1;
        assert_ne!(next_attempt.attempt_version(), projected.attempt_version);
        let mut next_start = uncertain.clone();
        next_start.attempt_started_at = uncertain
            .attempt_started_at
            .and_then(|started| started.checked_add(time::Duration::microseconds(1)));
        assert_ne!(next_start.attempt_version(), projected.attempt_version);
        // Re-reading the same row produces the same token.
        assert_eq!(uncertain.attempt_version(), projected.attempt_version);

        // An attempt that has not started yet uses 0 as its start marker.
        let requested = record(LabelStatus::Requested);
        assert_eq!(requested.attempt_version(), "0:1:0");
    }

    #[test]
    fn retry_and_void_requests_deserialize_without_or_with_an_attempt_version() {
        let retry: RetryShipmentLabelRequestDto =
            serde_json::from_value(serde_json::json!({ "confirm": true }))
                .expect("missing attempt_version still deserializes");
        assert_eq!(retry.attempt_version, "");
        let retry: RetryShipmentLabelRequestDto = serde_json::from_value(serde_json::json!({
            "confirm": true,
            "attempt_version": "2:2:1780308000000000000"
        }))
        .expect("attempt_version is accepted");
        assert_eq!(retry.attempt_version, "2:2:1780308000000000000");

        let void: VoidShipmentLabelRequestDto = serde_json::from_value(serde_json::json!({
            "mode": "portal",
            "confirm": true
        }))
        .expect("missing attempt_version still deserializes");
        assert_eq!(void.attempt_version, "");
        assert_eq!(void.mode, VoidLabelModeDto::Portal);
        let void: VoidShipmentLabelRequestDto = serde_json::from_value(serde_json::json!({
            "mode": "carrier",
            "confirm": true,
            "attempt_version": "1:2:42"
        }))
        .expect("attempt_version is accepted");
        assert_eq!(void.attempt_version, "1:2:42");
    }

    #[test]
    fn degraded_capability_offers_no_action_and_invites_a_reload() {
        let capability = AdminLabelCapabilityDto::unavailable_after_mutation();
        assert_eq!(capability.status, "unavailable");
        assert!(!capability.ready);
        assert!(!capability.can_generate);
        assert!(capability.supported);
        let reason = capability.generate_blocked_reason.expect("blocked reason");
        assert!(reason.contains("momentanément indisponibles"));
        assert!(reason.contains("Rechargez la page"));
        assert_eq!(capability.message, reason);
    }

    #[test]
    fn readiness_messages_point_credentials_to_the_server_admin_and_settings_to_delivery() {
        let credentials =
            label_readiness_message_fr(LabelReadinessStatus::MissingCredentials, "chronopost");
        assert!(credentials.contains("Identifiants d’étiquette absents"));
        assert!(credentials.contains("administrateur du serveur"));
        let invalid =
            label_readiness_message_fr(LabelReadinessStatus::InvalidCredentials, "chronopost");
        assert!(invalid.contains("administrateur du serveur"));
        let sender =
            label_readiness_message_fr(LabelReadinessStatus::MissingSender, "mondial_relay");
        assert!(sender.contains("Adresse d’expédition incomplète"));
        assert!(sender.contains("Livraison"));
        let product =
            label_readiness_message_fr(LabelReadinessStatus::MissingProductCode, "chronopost");
        assert!(product.contains("Code produit Chronopost manquant"));
        assert!(product.contains("Livraison"));
        let product_invalid =
            label_readiness_message_fr(LabelReadinessStatus::InvalidProductCode, "chronopost");
        assert!(product_invalid.contains("Livraison"));
    }
}
