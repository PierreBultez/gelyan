//! Contract documents frozen at sale time (`contract_documents`, spec §4, Art. L221-13).
//!
//! An order's contract snapshot references the EXACT texts the buyer received — the
//! merchant's terms and conditions, Gelyan's durable contract information block and the
//! model withdrawal form of Annex R221-1, plus the Annex I PDF for goods — by id and SHA-256. Rows are immutable in SQL
//! (no update, no delete, digest re-checked on insert), so a later edition of the terms
//! (published under a NEW version) can never change what an earlier order confirmation
//! carries. Re-registering an existing version with a different text is refused.

use base64::{Engine, engine::general_purpose::STANDARD};
use gelyan_types::GelyanError;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

/// Kind of a frozen contract document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContractDocumentKind {
    /// The merchant's general terms and conditions (text supplied by the merchant).
    Terms,
    /// Gelyan's durable contract information block (withdrawal, guarantees, refunds).
    ContractInformation,
    /// The model withdrawal form of Annex R221-1 of the French Consumer Code.
    WithdrawalForm,
    /// Commission Annex I colour artwork, encoded as Base64.
    GuaranteePdf,
}

impl ContractDocumentKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Terms => "terms",
            Self::ContractInformation => "contract_information",
            Self::WithdrawalForm => "withdrawal_form",
            Self::GuaranteePdf => "guarantee_pdf",
        }
    }
}

/// Reference stored in `orders.contract_snapshot.contract_documents.<kind>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContractDocumentRef {
    pub id: Uuid,
    pub version: String,
    pub sha256: String,
}

/// A frozen document loaded for rendering (digest verified).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContractDocument {
    pub kind: ContractDocumentKind,
    pub version: String,
    pub sha256: String,
    pub content_text: String,
}

/// Version of Gelyan's durable contract information block.
pub const CONTRACT_INFO_VERSION: &str = "informations-contrat-l221-13-v1";

pub const GUARANTEE_VERSION: &str = "ue-2025-1960-fr-v1";
pub const GUARANTEE_PDF: &[u8] = include_bytes!("garantie-legale-ue-fr-2025-1960.pdf");

/// Accessible companion to the official image. Keep the v1 text intact for earlier sales.
pub const GOODS_INFO_VERSION: &str = "informations-contrat-l221-13-biens-v3";
/// French Annex I in reading order. Attribution and merchant comments remain separate.
pub const GUARANTEE_TEXT: &str = "
GARANTIE LÉGALE

Protection offerte par la garantie légale minimale de deux ans sur des biens vendus dans l’Union européenne.

Les consommateurs peuvent faire valoir leurs droits au titre de la garantie légale de conformité, par exemple si les biens:
• ne correspondent pas à la description;
• ne fonctionnent pas comme prévu.

Les vendeurs sont responsables de tout défaut de conformité qui existait au moment de la livraison des biens et qui apparaît pendant la période de garantie légale. Les vendeurs se trouvant dans une telle situation sont tenus de proposer:
• une réparation gratuite ou un remplacement gratuit;
• dans certains cas, une réduction de prix ou un remboursement intégral.

Dans certains pays, la période de garantie légale est plus longue. Pour les biens d’occasion, une période plus courte peut s’appliquer, mais elle ne peut être inférieure à un an.

Pour en savoir plus sur vos droits dans un pays donné, scannez le code QR ci-dessous ou consultez le vendeur.
https://europa.eu/youreurope/garanties

Que faire
si vous recevez des biens non conformes:
1. contactez le vendeur dès que possible pour signaler le problème;
2. fournissez une preuve d’achat, telle qu’un reçu, une facture ou un relevé bancaire.

Les vendeurs et les producteurs peuvent également offrir des garanties commerciales, qui s’appliquent indépendamment de la garantie légale. Par exemple, il se peut que votre bien affiche ce label GARAN, représentant une garantie commerciale de durabilité offerte par le producteur sans frais supplémentaires et s’appliquant à l’ensemble du bien.

© Union européenne, 2026 — Commission européenne, règlement d’exécution (UE) 2025/1960, annexe I.
";

/// Version of the model withdrawal form (Annex R221-1).
pub const WITHDRAWAL_FORM_VERSION: &str = "formulaire-retractation-r221-1-v1";

/// Durable contract information sent with every order confirmation (original Gelyan text).
pub const CONTRACT_INFO_TEXT_V1: &str = "\
Informations contractuelles

1. Droit de rétractation
Pour un contrat de vente conclu à distance, vous disposez d'un délai de quatorze jours pour \
exercer votre droit de rétractation sans avoir à motiver votre décision ni à supporter d'autres \
coûts que ceux prévus ci-dessous. Le délai court à compter du jour où vous-même, ou un tiers \
désigné par vous autre que le transporteur, prenez physiquement possession du bien. Pour une \
commande livrée en plusieurs fois, il court à compter de la réception du dernier bien. Lorsque \
le délai expire un samedi, un dimanche ou un jour férié ou chômé, il est prolongé jusqu'au \
premier jour ouvrable suivant.

2. Exercice du droit de rétractation
Vous informez le vendeur de votre décision avant l'expiration du délai, au moyen du formulaire \
type reproduit dans ce message, de la fonction de rétractation en ligne lorsqu'elle est indiquée, \
ou de toute autre déclaration dénuée d'ambiguïté exprimant votre volonté de vous rétracter.

3. Effets de la rétractation
Le vendeur vous rembourse la totalité des sommes versées, frais de livraison initiaux compris \
(dans la limite du mode de livraison standard proposé), au plus tard quatorze jours à compter du \
jour où il est informé de votre décision. Il peut différer le remboursement jusqu'à la \
récupération des biens ou jusqu'à ce que vous ayez fourni une preuve de leur expédition, la date \
retenue étant celle du premier de ces faits. Le remboursement utilise le moyen de paiement de la \
transaction initiale, sauf accord exprès pour un autre moyen. Vous renvoyez les biens au plus \
tard quatorze jours après avoir communiqué votre décision ; les frais directs de renvoi sont à \
votre charge, sauf indication contraire du vendeur. Votre responsabilité n'est engagée qu'en cas \
de dépréciation des biens résultant de manipulations autres que celles nécessaires pour établir \
leur nature, leurs caractéristiques et leur bon fonctionnement.

4. Exceptions
Le droit de rétractation ne s'applique pas aux biens et contrats énumérés à l'article L221-28 du \
Code de la consommation, notamment les biens confectionnés selon vos spécifications ou nettement \
personnalisés, les biens susceptibles de se détériorer ou de se périmer rapidement et les biens \
descellés après la livraison qui ne peuvent être renvoyés pour des raisons d'hygiène ou de \
protection de la santé. Les articles concernés de votre commande sont signalés dans le \
récapitulatif.

5. Garanties légales
Indépendamment de toute garantie commerciale, le vendeur reste tenu de la garantie légale de \
conformité (articles L217-3 et suivants du Code de la consommation), qui s'applique pendant deux \
ans à compter de la délivrance du bien, et de la garantie des vices cachés (articles 1641 et \
suivants du Code civil), qui peut être mise en œuvre dans les deux ans de la découverte du \
vice. L'exercice du droit de rétractation laisse ces garanties intactes.

6. Conservation
Ce message, ses pièces jointes et les versions des documents qu'il cite constituent la \
confirmation du contrat sur support durable. Conservez-le.
";

/// Model withdrawal form of Annex R221-1 (statutory wording).
pub const WITHDRAWAL_FORM_TEXT_V1: &str = "\
Formulaire de rétractation

(Veuillez compléter et renvoyer le présent formulaire uniquement si vous souhaitez vous \
rétracter du contrat.)

À l'attention du vendeur (nom, adresse et adresse électronique indiqués dans la présente \
confirmation de commande) :

Je/nous (*) vous notifie/notifions (*) par la présente ma/notre (*) rétractation du contrat \
portant sur la vente du bien (*)/pour la prestation de services (*) ci-dessous :

Commandé le (*)/reçu le (*) :
Nom du (des) consommateur(s) :
Adresse du (des) consommateur(s) :
Signature du (des) consommateur(s) (uniquement en cas de notification du présent formulaire \
sur papier) :
Date :

(*) Rayez la mention inutile.
";

/// Lowercase hex SHA-256 of a UTF-8 text.
#[must_use]
pub fn sha256_hex(text: &str) -> String {
    hex_lower(&Sha256::digest(text.as_bytes()))
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(char::from(HEX[usize::from(b >> 4)]));
        out.push(char::from(HEX[usize::from(b & 0x0f)]));
    }
    out
}

fn conflict(kind: ContractDocumentKind, version: &str) -> GelyanError {
    GelyanError::Conflict {
        code: "contract_document_version_reused".to_owned(),
        message: format!(
            "{} version '{version}' is already registered with a different text; publish the new text under a new version",
            kind.as_str()
        ),
    }
}

fn validate(version: &str, text: &str) -> Result<(), GelyanError> {
    let version = version.trim();
    if version.is_empty() || version.chars().count() > 100 || text.trim().is_empty() {
        return Err(GelyanError::Validation {
            code: "invalid_contract_document".to_owned(),
            message: "a contract document needs a version (1-100 chars) and a non-empty text"
                .to_owned(),
            fields: Default::default(),
        });
    }
    if text.len() > 500_000 {
        return Err(GelyanError::Validation {
            code: "invalid_contract_document".to_owned(),
            message: "a contract document text is limited to 500 000 bytes".to_owned(),
            fields: Default::default(),
        });
    }
    Ok(())
}

/// Register (idempotently) a document version. The same version with a DIFFERENT text is
/// refused with `409 contract_document_version_reused`.
pub async fn register_contract_document(
    pool: &PgPool,
    kind: ContractDocumentKind,
    version: &str,
    text: &str,
) -> Result<ContractDocumentRef, GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;
    let reference = register_contract_document_tx(&mut tx, kind, version, text).await?;
    tx.commit().await.map_err(db_err)?;
    Ok(reference)
}

/// Freeze the documents of a sale inside the checkout transaction and return the JSON block
/// stored in `orders.contract_snapshot.contract_documents`.
///
/// Gelyan's contract information and model withdrawal form are always frozen. The terms are
/// frozen when their version has been registered (the server registers `GELYAN_TERMS_FILE`
/// at start-up and refuses to start without it outside demo mode); otherwise `terms` is
/// `null` and the confirmation email fails visibly with `contract_documents_missing`.
pub async fn freeze_contract_documents_tx(
    tx: &mut Transaction<'_, Postgres>,
    terms_version: &str,
    has_goods: bool,
) -> Result<serde_json::Value, GelyanError> {
    let (version, text, guarantee) = if has_goods {
        let artwork = register_contract_document_tx(
            tx,
            ContractDocumentKind::GuaranteePdf,
            GUARANTEE_VERSION,
            &STANDARD.encode(GUARANTEE_PDF),
        )
        .await?;
        (
            GOODS_INFO_VERSION,
            format!("{CONTRACT_INFO_TEXT_V1}{GUARANTEE_TEXT}"),
            Some(artwork),
        )
    } else {
        (
            CONTRACT_INFO_VERSION,
            CONTRACT_INFO_TEXT_V1.to_owned(),
            None,
        )
    };
    let info = register_contract_document_tx(
        tx,
        ContractDocumentKind::ContractInformation,
        version,
        &text,
    )
    .await?;
    let form = register_contract_document_tx(
        tx,
        ContractDocumentKind::WithdrawalForm,
        WITHDRAWAL_FORM_VERSION,
        WITHDRAWAL_FORM_TEXT_V1,
    )
    .await?;
    let terms: Option<(Uuid, String)> = sqlx::query_as(
        "SELECT id, content_sha256 FROM contract_documents WHERE kind = 'terms' AND version = $1",
    )
    .bind(terms_version.trim())
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_err)?;
    Ok(serde_json::json!({
        "terms": terms.map(|(id, sha256)| ContractDocumentRef {
            id,
            version: terms_version.trim().to_owned(),
            sha256,
        }),
        "contract_information": info,
        "withdrawal_form": form,
        "guarantee_pdf": guarantee,
    }))
}

pub async fn register_contract_document_tx(
    tx: &mut Transaction<'_, Postgres>,
    kind: ContractDocumentKind,
    version: &str,
    text: &str,
) -> Result<ContractDocumentRef, GelyanError> {
    validate(version, text)?;
    let version = version.trim();
    let sha = sha256_hex(text);
    sqlx::query(
        r#"INSERT INTO contract_documents (kind, version, content_text, content_sha256)
           VALUES ($1, $2, $3, $4)
           ON CONFLICT (kind, version) DO NOTHING"#,
    )
    .bind(kind.as_str())
    .bind(version)
    .bind(text)
    .bind(&sha)
    .execute(&mut **tx)
    .await
    .map_err(db_err)?;
    let (id, stored_sha): (Uuid, String) = sqlx::query_as(
        "SELECT id, content_sha256 FROM contract_documents WHERE kind = $1 AND version = $2",
    )
    .bind(kind.as_str())
    .bind(version)
    .fetch_one(&mut **tx)
    .await
    .map_err(db_err)?;
    if stored_sha != sha {
        return Err(conflict(kind, version));
    }
    Ok(ContractDocumentRef {
        id,
        version: version.to_owned(),
        sha256: stored_sha,
    })
}

/// Load a frozen document by reference, verifying that it still matches the digest recorded
/// in the order snapshot.
pub async fn load_contract_document(
    pool: &PgPool,
    kind: ContractDocumentKind,
    reference: &ContractDocumentRef,
) -> Result<Option<ContractDocument>, GelyanError> {
    let row: Option<(String, String, String, String)> = sqlx::query_as(
        "SELECT kind, version, content_text, content_sha256 FROM contract_documents WHERE id = $1",
    )
    .bind(reference.id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;
    let Some((stored_kind, version, content_text, sha)) = row else {
        return Ok(None);
    };
    if stored_kind != kind.as_str()
        || version != reference.version
        || sha != reference.sha256
        || sha256_hex(&content_text) != sha
    {
        return Ok(None);
    }
    Ok(Some(ContractDocument {
        kind,
        version,
        sha256: sha,
        content_text,
    }))
}

fn db_err(err: sqlx::Error) -> GelyanError {
    tracing::error!(error = %err, "contract_documents database error");
    GelyanError::Internal {
        message: format!("database error: {err}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digest_is_lowercase_hex_sha256() {
        assert_eq!(
            sha256_hex("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn builtin_texts_cover_the_statutory_elements() {
        assert!(WITHDRAWAL_FORM_TEXT_V1.contains("Rayez la mention inutile"));
        assert!(WITHDRAWAL_FORM_TEXT_V1.contains("Commandé le (*)/reçu le (*)"));
        assert!(CONTRACT_INFO_TEXT_V1.contains("quatorze jours"));
        assert!(CONTRACT_INFO_TEXT_V1.contains("L217-3"));
        assert!(CONTRACT_INFO_TEXT_V1.contains("L221-28"));
    }
}
