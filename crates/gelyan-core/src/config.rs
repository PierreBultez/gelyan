//! Declarative multi-scope module configuration engine (`config_values`) with
//! scope inheritance (`Store -> Channel -> Global -> Rust schema default`)
//! and `AES-256-GCM` encryption at rest for `Secret` fields (`GELYAN_MASTER_KEY`).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use aes_gcm::aead::{Aead, Payload};
use aes_gcm::{Aes256Gcm, KeyInit, Nonce};
use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::{STANDARD as BASE64_STD, URL_SAFE, URL_SAFE_NO_PAD};
use gelyan_ext::{ConfigResolver, GelyanModule, GelyanRegistry, ModuleProfile, ProfileSecret};
use gelyan_types::{
    ConfigFieldSchemaWithMetadata, ConfigFieldType, ConfigSectionSchemaWithMetadata, GelyanError,
    Scope, ScopeLevel,
};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use time::OffsetDateTime;
use uuid::Uuid;

const CIPHERTEXT_VERSION_V1: u8 = 1;
const AES_GCM_NONCE_LEN: usize = 12;
const MASTER_KEY_LEN: usize = 32;

/// 256-bit master encryption key used to protect `Secret` fields in `config_values`.
#[derive(Clone)]
pub struct MasterKey {
    bytes: [u8; MASTER_KEY_LEN],
}

impl std::fmt::Debug for MasterKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("MasterKey([REDACTED])")
    }
}

impl MasterKey {
    /// Construct a [`MasterKey`] from raw 32-byte key material.
    #[must_use]
    pub const fn from_bytes(bytes: [u8; MASTER_KEY_LEN]) -> Self {
        Self { bytes }
    }

    /// Generate a fresh random 256-bit key (useful in tests and demo mode fallback).
    #[must_use]
    pub fn generate() -> Self {
        let mut bytes = [0_u8; MASTER_KEY_LEN];
        rand::rng().fill_bytes(&mut bytes);
        Self { bytes }
    }

    /// Derive an independent 256-bit key for one purpose (HMAC-SHA256 of the label under the
    /// master key). The master key itself never signs anything directly.
    #[must_use]
    pub fn derive_key(&self, label: &str) -> [u8; MASTER_KEY_LEN] {
        use hmac::{Hmac, KeyInit, Mac};
        let mut mac = <Hmac<sha2::Sha256> as KeyInit>::new_from_slice(&self.bytes)
            .unwrap_or_else(|_| unreachable!("HMAC accepts keys of any length"));
        mac.update(label.as_bytes());
        let mut out = [0_u8; MASTER_KEY_LEN];
        out.copy_from_slice(&mac.finalize().into_bytes());
        out
    }

    /// Parse `GELYAN_MASTER_KEY` encoded as either:
    /// - 64 hexadecimal ASCII characters (32 bytes), or
    /// - standard / URL-safe base64 decoding to exactly 32 bytes.
    pub fn parse(raw: &str) -> Result<Self, GelyanError> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(GelyanError::Validation {
                code: "invalid_master_key".to_owned(),
                message: "GELYAN_MASTER_KEY must not be empty".to_owned(),
                fields: BTreeMap::new(),
            });
        }

        if trimmed.len() == 64
            && trimmed.bytes().all(|b| b.is_ascii_hexdigit())
            && let Ok(decoded) = decode_hex_32(trimmed)
        {
            return Ok(Self { bytes: decoded });
        }

        for engine in [&BASE64_STD, &URL_SAFE, &URL_SAFE_NO_PAD] {
            if let Ok(decoded) = engine.decode(trimmed)
                && decoded.len() == MASTER_KEY_LEN
            {
                let mut bytes = [0_u8; MASTER_KEY_LEN];
                bytes.copy_from_slice(&decoded);
                return Ok(Self { bytes });
            }
        }

        Err(GelyanError::Validation {
            code: "invalid_master_key".to_owned(),
            message:
                "GELYAN_MASTER_KEY must decode to exactly 32 bytes (64 hex chars or 32-byte base64)"
                    .to_owned(),
            fields: BTreeMap::new(),
        })
    }

    /// Encrypt plaintext bytes with `AES-256-GCM` binding scope/module/path as AAD.
    ///
    /// Wire format: `[version: 1B (0x01) || nonce: 12B || ciphertext + 16B GCM tag]`.
    pub fn encrypt(&self, plaintext: &[u8], aad: &[u8]) -> Result<Vec<u8>, GelyanError> {
        let cipher = Aes256Gcm::new_from_slice(&self.bytes).map_err(|_| GelyanError::Internal {
            message: "failed to initialize AES-256-GCM cipher".to_owned(),
        })?;
        let mut nonce_bytes = [0_u8; AES_GCM_NONCE_LEN];
        rand::rng().fill_bytes(&mut nonce_bytes);
        let nonce = Nonce::from_slice(&nonce_bytes);

        let ciphertext = cipher
            .encrypt(
                nonce,
                Payload {
                    msg: plaintext,
                    aad,
                },
            )
            .map_err(|_| GelyanError::Internal {
                message: "AES-256-GCM encryption failed".to_owned(),
            })?;

        let mut out = Vec::with_capacity(1 + AES_GCM_NONCE_LEN + ciphertext.len());
        out.push(CIPHERTEXT_VERSION_V1);
        out.extend_from_slice(&nonce_bytes);
        out.extend_from_slice(&ciphertext);
        Ok(out)
    }

    /// Decrypt ciphertext produced by [`Self::encrypt`] verifying the exact AAD binding.
    pub fn decrypt(&self, blob: &[u8], aad: &[u8]) -> Result<Vec<u8>, GelyanError> {
        if blob.len() < 1 + AES_GCM_NONCE_LEN + 16 {
            return Err(GelyanError::Internal {
                message: "corrupted encrypted configuration payload (too short)".to_owned(),
            });
        }
        if blob[0] != CIPHERTEXT_VERSION_V1 {
            return Err(GelyanError::Internal {
                message: format!("unsupported encrypted config version {}", blob[0]),
            });
        }
        let nonce = Nonce::from_slice(&blob[1..=AES_GCM_NONCE_LEN]);
        let ciphertext = &blob[1 + AES_GCM_NONCE_LEN..];

        let cipher = Aes256Gcm::new_from_slice(&self.bytes).map_err(|_| GelyanError::Internal {
            message: "failed to initialize AES-256-GCM cipher".to_owned(),
        })?;
        cipher
            .decrypt(
                nonce,
                Payload {
                    msg: ciphertext,
                    aad,
                },
            )
            .map_err(|_| GelyanError::Internal {
                message: "AES-256-GCM decryption failed (invalid key or tampered AAD/ciphertext)"
                    .to_owned(),
            })
    }
}

fn decode_hex_32(hex: &str) -> Result<[u8; 32], ()> {
    let bytes = hex.as_bytes();
    if bytes.len() != 64 {
        return Err(());
    }
    let mut out = [0_u8; 32];
    let (pairs, _) = bytes.as_chunks::<2>();
    for (i, pair) in pairs.iter().enumerate() {
        let hi = hex_nibble(pair[0])?;
        let lo = hex_nibble(pair[1])?;
        out[i] = (hi << 4) | lo;
    }
    Ok(out)
}

fn hex_nibble(b: u8) -> Result<u8, ()> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        _ => Err(()),
    }
}

fn config_aad(scope: Scope, module_id: &str, path: &str) -> Vec<u8> {
    let scope_id = scope
        .id()
        .map(|id| id.to_string())
        .unwrap_or_else(|| "global".to_owned());
    format!(
        "gelyan:config:v1:{}:{}:{module_id}:{path}",
        scope.scope_type(),
        scope_id
    )
    .into_bytes()
}

/// One stored configuration value with the exact scope it was stored at (secrets decrypted).
#[derive(Clone)]
pub struct ScopedConfigRow {
    pub scope: Scope,
    pub path: String,
    pub value: Option<serde_json::Value>,
    pub secret: Option<String>,
}

impl std::fmt::Debug for ScopedConfigRow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScopedConfigRow")
            .field("scope", &self.scope)
            .field("path", &self.path)
            .field("value", &self.value)
            .field("secret", &self.secret.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

/// Origin of a resolved configuration value in the inheritance hierarchy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfigValueSource {
    Store,
    Channel,
    Global,
    Default,
    Unset,
}

/// Resolved configuration field value returned to Admin APIs (secrets are ALWAYS masked).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResolvedConfigEntry {
    pub module_id: String,
    pub path: String,
    pub field_type: ConfigFieldType,
    /// Resolved non-secret JSON value (`None` for `Secret` fields or unset non-secret fields).
    pub value: Option<serde_json::Value>,
    /// True if this field is a `Secret` field.
    pub is_secret: bool,
    /// True when an encrypted secret exists at the effective scope (never exposes plaintext).
    pub secret_configured: bool,
    /// Which scope provided the effective value (`store | channel | global | default | unset`).
    pub source: ConfigValueSource,
    /// True when no explicit override row exists on the requested target scope.
    pub is_inherited: bool,
    pub updated_at: Option<OffsetDateTime>,
}

/// Single configuration update entry submitted by `PUT /api/admin/v1/config/values`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConfigValueUpdate {
    pub module_id: String,
    pub path: String,
    /// New value to persist on the target scope (`None` leaves existing secret untouched when `!inherit`).
    pub value: Option<serde_json::Value>,
    /// When `true`, deletes any explicit override row at the target scope so it inherits from parent/default.
    #[serde(default)]
    pub inherit: bool,
}

/// Store descriptor returned by `GET /api/admin/v1/scopes`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminScopeStore {
    pub id: Uuid,
    pub channel_id: Uuid,
    pub root_category_id: Option<Uuid>,
    pub code: String,
    pub name: String,
    pub locale: String,
    pub base_url: String,
    pub is_default: bool,
    pub is_active: bool,
}

/// Channel with nested stores returned by `GET /api/admin/v1/scopes`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminScopeChannel {
    pub id: Uuid,
    pub code: String,
    pub name: String,
    pub base_currency: String,
    pub default_country: String,
    pub is_active: bool,
    /// Whether the channel's catalogue prices include VAT.
    pub default_tax_included: bool,
    /// IANA time zone of the channel's legal entity: the zone in which Admin wall-clock dates
    /// (e.g. cart price rule validity periods) are entered and converted.
    pub timezone: String,
    pub stores: Vec<AdminScopeStore>,
}

/// List all channels and their stores for the Admin scope selector.
pub async fn list_admin_scopes(pool: &PgPool) -> Result<Vec<AdminScopeChannel>, GelyanError> {
    let channel_rows = sqlx::query!(
        r#"
        SELECT ch.id, ch.code, ch.name, ch.base_currency, ch.default_country, ch.is_active,
               ch.default_tax_included, le.timezone
        FROM channels ch
        JOIN legal_entities le ON le.id = ch.legal_entity_id
        ORDER BY ch.code ASC
        "#
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    let store_rows = sqlx::query!(
        r#"
        SELECT id, channel_id, root_category_id, code, name, locale, base_url, is_default, is_active
        FROM stores
        ORDER BY is_default DESC, code ASC
        "#
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    let mut stores_by_channel: HashMap<Uuid, Vec<AdminScopeStore>> = HashMap::new();
    for s in store_rows {
        stores_by_channel
            .entry(s.channel_id)
            .or_default()
            .push(AdminScopeStore {
                id: s.id,
                channel_id: s.channel_id,
                root_category_id: s.root_category_id,
                code: s.code,
                name: s.name,
                locale: s.locale,
                base_url: s.base_url,
                is_default: s.is_default,
                is_active: s.is_active,
            });
    }

    Ok(channel_rows
        .into_iter()
        .map(|ch| {
            let stores = stores_by_channel.remove(&ch.id).unwrap_or_default();
            AdminScopeChannel {
                id: ch.id,
                code: ch.code,
                name: ch.name,
                base_currency: ch.base_currency.trim().to_owned(),
                default_country: ch.default_country.trim().to_owned(),
                is_active: ch.is_active,
                default_tax_included: ch.default_tax_included,
                timezone: ch.timezone,
                stores,
            }
        })
        .collect())
}

/// Runtime multi-scope configuration service backed by PostgreSQL `config_values`
/// and validated module [`ConfigSectionSchemaWithMetadata`] definitions.
#[derive(Clone)]
pub struct ConfigService {
    pool: PgPool,
    master_key: MasterKey,
    sections: Arc<Vec<ConfigSectionSchemaWithMetadata>>,
    legacy_sections: Arc<Vec<gelyan_types::ConfigSectionSchema>>,
    validators: Arc<HashMap<String, Arc<dyn GelyanModule>>>,
    kulamail_test_spaces: bool,
}

impl std::fmt::Debug for ConfigService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConfigService")
            .field("sections_count", &self.sections.len())
            .field("validators_count", &self.validators.len())
            .finish_non_exhaustive()
    }
}

impl ConfigService {
    /// Construct a [`ConfigService`] directly from a validated [`GelyanRegistry`].
    #[must_use]
    pub fn from_registry(pool: PgPool, master_key: MasterKey, registry: &GelyanRegistry) -> Self {
        let validators: HashMap<String, Arc<dyn GelyanModule>> = registry
            .modules()
            .iter()
            .map(|m| (m.id().to_owned(), m.clone()))
            .collect();
        Self {
            pool,
            master_key,
            sections: Arc::new(registry.config_sections_with_metadata().to_vec()),
            legacy_sections: Arc::new(registry.config_sections().to_vec()),
            validators: Arc::new(validators),
            kulamail_test_spaces: false,
        }
    }

    /// Construct a [`ConfigService`] from explicit validated [`ConfigSectionSchemaWithMetadata`] sections.
    pub fn new(
        pool: PgPool,
        master_key: MasterKey,
        sections: Vec<gelyan_types::ConfigSectionSchema>,
    ) -> Result<Self, GelyanError> {
        Self::new_with_metadata(
            pool,
            master_key,
            sections.into_iter().map(Into::into).collect(),
        )
    }

    pub fn new_with_metadata(
        pool: PgPool,
        master_key: MasterKey,
        sections: Vec<ConfigSectionSchemaWithMetadata>,
    ) -> Result<Self, GelyanError> {
        for section in &sections {
            section.validate()?;
        }
        Ok(Self {
            pool,
            master_key,
            legacy_sections: Arc::new(sections.iter().cloned().map(Into::into).collect()),
            sections: Arc::new(sections),
            validators: Arc::new(HashMap::new()),
            kulamail_test_spaces: false,
        })
    }

    /// Let stores send through a KulaMail test space, which simulates deliveries. Only for an
    /// environment closed to customers (`GELYAN_PREPRODUCTION`).
    #[must_use]
    pub const fn with_kulamail_test_spaces(mut self, allowed: bool) -> Self {
        self.kulamail_test_spaces = allowed;
        self
    }

    pub(crate) const fn kulamail_test_spaces(&self) -> bool {
        self.kulamail_test_spaces
    }

    /// Attach module validators invoked inside [`Self::update_values`] before committing (`M13`).
    #[must_use]
    pub fn with_validators(mut self, modules: Vec<Arc<dyn GelyanModule>>) -> Self {
        let map: HashMap<String, Arc<dyn GelyanModule>> = modules
            .into_iter()
            .map(|m| (m.id().to_owned(), m))
            .collect();
        self.validators = Arc::new(map);
        self
    }

    /// Read every stored value of `module_id` along the `Store -> Channel -> Global` chain of
    /// `store_id` in ONE query (one database snapshot), decrypting secrets with the AAD of the
    /// scope they are stored at. Used to resolve coherent multi-field profiles (an SMTP relay
    /// and the credentials of that same scope) without mixing two configuration versions.
    pub async fn module_scope_snapshot(
        &self,
        store_id: Uuid,
        module_id: &str,
    ) -> Result<Vec<ScopedConfigRow>, GelyanError> {
        type SnapshotRow = (
            String,
            Option<Uuid>,
            String,
            Option<serde_json::Value>,
            Option<Vec<u8>>,
        );
        let rows: Vec<SnapshotRow> = sqlx::query_as(
            r#"
                WITH chain AS (SELECT id, channel_id FROM stores WHERE id = $1)
                SELECT cv.scope_type, cv.scope_id, cv.path, cv.value_json, cv.encrypted_value
                FROM config_values cv, chain
                WHERE cv.module_id = $2
                  AND (
                      (cv.scope_type = 'global' AND cv.scope_id IS NULL)
                      OR (cv.scope_type = 'channel' AND cv.scope_id = chain.channel_id)
                      OR (cv.scope_type = 'store' AND cv.scope_id = chain.id)
                  )
                "#,
        )
        .bind(store_id)
        .bind(module_id)
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)?;
        let mut out = Vec::with_capacity(rows.len());
        for (scope_type, scope_id, path, value_json, encrypted) in rows {
            let scope = match (scope_type.as_str(), scope_id) {
                ("global", None) => Scope::Global,
                ("channel", Some(id)) => Scope::Channel(id),
                ("store", Some(id)) => Scope::Store(id),
                _ => {
                    return Err(GelyanError::Internal {
                        message: "invalid scope row in config_values".to_owned(),
                    });
                }
            };
            let secret = match encrypted {
                Some(blob) => {
                    let aad = config_aad(scope, module_id, &path);
                    let plain = self.master_key.decrypt(&blob, &aad)?;
                    Some(String::from_utf8(plain).map_err(|_| GelyanError::Internal {
                        message: "decrypted secret is not valid UTF-8".to_owned(),
                    })?)
                }
                None => None,
            };
            out.push(ScopedConfigRow {
                scope,
                path,
                value: value_json,
                secret,
            });
        }
        Ok(out)
    }

    /// Key that protects credentials stored outside `config_values`.
    pub(crate) const fn master_key(&self) -> &MasterKey {
        &self.master_key
    }

    /// Key that signs privacy capability links (verification and export download).
    pub fn privacy_capability_key(&self) -> crate::privacy::CapabilityKey {
        crate::privacy::CapabilityKey::new(
            self.master_key.derive_key("gelyan/privacy-capability/v1"),
        )
    }

    /// Key that signs account and guest-tracking links (P1.4a).
    pub fn account_token_key(&self) -> crate::accounts::AccountTokenKey {
        crate::accounts::AccountTokenKey::new(self.master_key.derive_key("gelyan/account-token/v1"))
    }

    /// Key of the login throttle subjects and silent request quotas (P1.4a).
    pub fn account_throttle_key(&self) -> crate::accounts::ThrottleKey {
        crate::accounts::ThrottleKey::new(self.master_key.derive_key("gelyan/login-throttle/v1"))
    }

    /// Key that signs the contact form minimum-fill duration tokens (P1.4g).
    pub fn contact_token_key(&self) -> crate::contact::ContactTokenKey {
        crate::contact::ContactTokenKey::new(
            self.master_key.derive_key("gelyan/contact-form-token/v1"),
        )
    }

    /// Key that hashes the per-address contact-form rate-limit counters.
    pub fn contact_rate_secret(&self) -> [u8; 32] {
        self.master_key.derive_key("gelyan/contact-rate/v1")
    }

    /// Both account keys.
    pub fn account_keys(&self) -> crate::accounts::AccountKeys {
        crate::accounts::AccountKeys {
            tokens: self.account_token_key(),
            throttle: self.account_throttle_key(),
        }
    }

    /// HMAC key for guest-email coupon usage counters (`docs/specs/cart-price-rules-and-coupons.md §6`).
    pub fn coupon_subject_key(&self) -> crate::promotions::CouponSubjectKey {
        crate::promotions::CouponSubjectKey::new(
            self.master_key.derive_key("gelyan/coupon-guest-subject/v1"),
        )
    }

    /// All registered declarative configuration sections.
    #[must_use]
    pub fn schemas(&self) -> &[gelyan_types::ConfigSectionSchema] {
        &self.legacy_sections
    }

    /// All active schemas with metadata for declarative Admin settings.
    #[must_use]
    pub fn schemas_with_metadata(&self) -> &[ConfigSectionSchemaWithMetadata] {
        &self.sections
    }

    fn find_field(
        &self,
        module_id: &str,
        path: &str,
    ) -> Option<(
        &ConfigSectionSchemaWithMetadata,
        &ConfigFieldSchemaWithMetadata,
    )> {
        for section in self.sections.iter() {
            if section.module_id == module_id
                && let Some(field) = section.fields.iter().find(|f| f.path == path)
            {
                return Some((section, field));
            }
        }
        None
    }

    /// Resolve the parent channel for a [`Scope`] and validate the referenced scope entity exists.
    async fn resolve_scope_chain(
        &self,
        scope: Scope,
    ) -> Result<(Option<Uuid>, Option<Uuid>), GelyanError> {
        match scope {
            Scope::Global => Ok((None, None)),
            Scope::Channel(channel_id) => {
                let exists: bool = sqlx::query_scalar!(
                    r#"SELECT EXISTS(SELECT 1 FROM channels WHERE id = $1) AS "exists!""#,
                    channel_id,
                )
                .fetch_one(&self.pool)
                .await
                .map_err(db_err)?;
                if !exists {
                    return Err(GelyanError::NotFound {
                        resource: format!("channel {channel_id}"),
                    });
                }
                Ok((Some(channel_id), None))
            }
            Scope::Store(store_id) => {
                let channel_id: Option<Uuid> =
                    sqlx::query_scalar!("SELECT channel_id FROM stores WHERE id = $1", store_id,)
                        .fetch_optional(&self.pool)
                        .await
                        .map_err(db_err)?;
                let Some(channel_id) = channel_id else {
                    return Err(GelyanError::NotFound {
                        resource: format!("store {store_id}"),
                    });
                };
                Ok((Some(channel_id), Some(store_id)))
            }
        }
    }

    /// Resolve all registered module configuration fields for the requested `scope`,
    /// applying strict `Store -> Channel -> Global -> Rust schema default` inheritance.
    ///
    /// **Security**: `Secret` fields NEVER return plaintext; `value` is always `None` and
    /// `secret_configured` indicates whether an encrypted secret exists at the effective scope.
    pub async fn get_resolved_values(
        &self,
        scope: Scope,
    ) -> Result<Vec<ResolvedConfigEntry>, GelyanError> {
        let (channel_id, store_id) = self.resolve_scope_chain(scope).await?;

        let rows = sqlx::query!(
            r#"
            SELECT scope_type, scope_id, module_id, path, value_json, is_secret,
                   (encrypted_value IS NOT NULL) AS "has_encrypted!", updated_at
            FROM config_values
            WHERE (scope_type = 'global' AND scope_id IS NULL)
               OR ($1::uuid IS NOT NULL AND scope_type = 'channel' AND scope_id = $1)
               OR ($2::uuid IS NOT NULL AND scope_type = 'store' AND scope_id = $2)
            "#,
            channel_id,
            store_id,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)?;

        #[derive(Clone)]
        struct StoredRow {
            value_json: Option<serde_json::Value>,
            is_secret: bool,
            has_encrypted: bool,
            updated_at: OffsetDateTime,
        }

        let mut global_map: HashMap<(String, String), StoredRow> = HashMap::new();
        let mut channel_map: HashMap<(String, String), StoredRow> = HashMap::new();
        let mut store_map: HashMap<(String, String), StoredRow> = HashMap::new();

        for row in rows {
            let key = (row.module_id, row.path);
            let item = StoredRow {
                value_json: row.value_json,
                is_secret: row.is_secret,
                has_encrypted: row.has_encrypted,
                updated_at: row.updated_at,
            };
            match row.scope_type.as_str() {
                "global" => {
                    global_map.insert(key, item);
                }
                "channel" => {
                    channel_map.insert(key, item);
                }
                "store" => {
                    store_map.insert(key, item);
                }
                _ => {}
            }
        }

        let mut entries = Vec::new();
        for section in self.sections.iter() {
            for field in &section.fields {
                let key = (section.module_id.clone(), field.path.clone());
                let is_secret = field.field_type == ConfigFieldType::Secret;

                let (source, chosen) = if let Some(s) = store_map.get(&key) {
                    (ConfigValueSource::Store, Some(s))
                } else if let Some(c) = channel_map.get(&key) {
                    (ConfigValueSource::Channel, Some(c))
                } else if let Some(g) = global_map.get(&key) {
                    (ConfigValueSource::Global, Some(g))
                } else if field.default_value.is_some() {
                    (ConfigValueSource::Default, None)
                } else {
                    (ConfigValueSource::Unset, None)
                };

                let has_own_override = match scope {
                    Scope::Global => global_map.contains_key(&key),
                    Scope::Channel(_) => channel_map.contains_key(&key),
                    Scope::Store(_) => store_map.contains_key(&key),
                };

                let (value, secret_configured, updated_at) = match chosen {
                    Some(row) if is_secret || row.is_secret => {
                        (None, row.has_encrypted, Some(row.updated_at))
                    }
                    Some(row) => (row.value_json.clone(), false, Some(row.updated_at)),
                    None => (
                        if is_secret {
                            None
                        } else {
                            field.default_value.clone()
                        },
                        false,
                        None,
                    ),
                };

                entries.push(ResolvedConfigEntry {
                    module_id: section.module_id.clone(),
                    path: field.path.clone(),
                    field_type: field.field_type,
                    value,
                    is_secret,
                    secret_configured,
                    source,
                    is_inherited: !has_own_override,
                    updated_at,
                });
            }
        }

        Ok(entries)
    }

    /// Validate and atomically persist configuration updates for the target `scope`.
    ///
    /// - Rejects unknown `(module_id, path)` keys.
    /// - Enforces `ConfigSectionSchemaWithMetadata::scope_level` boundaries (e.g. a `Global` section cannot be
    ///   overridden at `Channel` or `Store` scope).
    /// - Validates every value strictly against [`ConfigFieldSchemaWithMetadata::validate_value`].
    /// - Encrypts `Secret` values with `AES-256-GCM` + AAD; when `is_secret` and `value.is_none()`
    ///   with `inherit == false`, keeps any existing encrypted secret untouched.
    pub async fn update_values(
        &self,
        scope: Scope,
        updates: &[ConfigValueUpdate],
    ) -> Result<Vec<ResolvedConfigEntry>, GelyanError> {
        let (channel_id, store_id) = self.resolve_scope_chain(scope).await?;

        let mut tx = self.pool.begin().await.map_err(db_err)?;
        crate::offers::guard_all_tx(&mut tx).await?;
        // Saves of a module's settings wait for orders relying on its current version, and those
        // orders see this save once committed (P14C-001). Locked in sorted order.
        let modules: BTreeSet<&str> = updates.iter().map(|u| u.module_id.as_str()).collect();
        for module_id in modules {
            sqlx::query(crate::pickup::LOCK_MODULE_SETTINGS_SQL)
                .bind(module_id)
                .execute(&mut *tx)
                .await
                .map_err(db_err)?;
        }
        let mut touched_modules: BTreeSet<String> = BTreeSet::new();
        let kulamail_stores = if updates
            .iter()
            .any(|item| item.module_id == crate::mail::MAIL_MODULE_ID)
        {
            Some(crate::mail::kulamail::connection::stores_in_use_tx(&mut tx).await?)
        } else {
            None
        };

        for item in updates {
            touched_modules.insert(item.module_id.clone());
            let Some((section, field)) = self.find_field(&item.module_id, &item.path) else {
                let mut fields = BTreeMap::new();
                fields.insert(
                    format!("{}.{}", item.module_id, item.path),
                    vec!["unknown configuration field".to_owned()],
                );
                return Err(GelyanError::Validation {
                    code: "unknown_config_field".to_owned(),
                    message: format!(
                        "configuration field '{}.{}' is not registered",
                        item.module_id, item.path
                    ),
                    fields,
                });
            };

            if !scope_allows_override(section.scope_level, scope.level()) {
                let mut fields = BTreeMap::new();
                fields.insert(
                    format!("{}.{}", item.module_id, item.path),
                    vec![format!(
                        "field supports scope up to '{}', cannot override at '{}'",
                        section.scope_level.as_str(),
                        scope.scope_type()
                    )],
                );
                return Err(GelyanError::Validation {
                    code: "invalid_config_scope".to_owned(),
                    message: format!(
                        "cannot configure '{}.{}' at {} scope",
                        item.module_id,
                        item.path,
                        scope.scope_type()
                    ),
                    fields,
                });
            }

            if item.inherit {
                delete_override_tx(&mut tx, scope, &item.module_id, &item.path).await?;
                continue;
            }

            let is_secret = field.field_type == ConfigFieldType::Secret;

            if is_secret {
                let Some(val) = &item.value else {
                    // Explicit no-op for masked secret fields left blank in Admin UI.
                    continue;
                };
                if val.as_str().is_some_and(str::is_empty) {
                    // Empty string on Secret field leaves existing secret unchanged.
                    continue;
                }
                field.validate_value(val)?;
                let plaintext = val.as_str().ok_or_else(|| GelyanError::Validation {
                    code: "invalid_config_value".to_owned(),
                    message: "secret value must be a string".to_owned(),
                    fields: BTreeMap::new(),
                })?;
                let aad = config_aad(scope, &item.module_id, &item.path);
                let encrypted = self.master_key.encrypt(plaintext.as_bytes(), &aad)?;
                upsert_secret_tx(&mut tx, scope, &item.module_id, &item.path, &encrypted).await?;
            } else {
                let Some(val) = &item.value else {
                    if field.required {
                        let mut fields = BTreeMap::new();
                        fields.insert(
                            field.path.clone(),
                            vec!["required configuration field cannot be null".to_owned()],
                        );
                        return Err(GelyanError::Validation {
                            code: "invalid_config_value".to_owned(),
                            message: format!(
                                "required config field '{}.{}' cannot be null",
                                item.module_id, item.path
                            ),
                            fields,
                        });
                    }
                    delete_override_tx(&mut tx, scope, &item.module_id, &item.path).await?;
                    continue;
                };
                field.validate_value(val)?;
                upsert_plain_tx(&mut tx, scope, &item.module_id, &item.path, val).await?;
            }
        }

        // Run cross-field & security validation hooks (`GelyanModule::validate_config`)
        // on the uncommitted merged effective configuration BEFORE committing (`M13` / `C2`).
        for module_id in &touched_modules {
            if let Some(validator) = self.validators.get(module_id) {
                let merged = self
                    .load_effective_module_values_tx(&mut tx, channel_id, store_id, module_id)
                    .await?;
                validator.validate_config(scope, &merged)?;
            }
            if module_id == crate::cms::CMS_MODULE_ID {
                let merged = self
                    .load_effective_module_values_tx(&mut tx, channel_id, store_id, module_id)
                    .await?;
                crate::cms::validate_cms_config(&merged)?;
            }
            if module_id == crate::mail::MAIL_MODULE_ID {
                let merged = self
                    .load_effective_module_values_tx(&mut tx, channel_id, store_id, module_id)
                    .await?;
                crate::mail::settings::validate_saved_mail_config(&merged)?;
                if let Some(before) = &kulamail_stores {
                    crate::mail::kulamail::connection::require_ready_tx(
                        &mut tx,
                        before,
                        self.kulamail_test_spaces,
                    )
                    .await?;
                }
            }
        }

        if updates.iter().any(|item| {
            item.module_id == crate::swatches::SWATCHES_MODULE_ID
                && matches!(
                    item.path.as_str(),
                    crate::swatches::CONFIG_SWATCH_SHOW_OOS
                        | crate::swatches::CONFIG_SWATCH_SHOW_IN_LIST
                        | crate::swatches::CONFIG_SWATCH_PER_PRODUCT
                )
        }) {
            sqlx::query!(
                r#"
                INSERT INTO async_jobs (queue, job_type, payload, max_attempts)
                SELECT 'default', $1, jsonb_build_object('product_id', p.id), 5
                FROM products p
                WHERE p.product_type = 'configurable' AND p.status = 'active'
                  AND ($2::uuid IS NULL OR EXISTS (
                      SELECT 1 FROM product_channels pc WHERE pc.product_id = p.id AND pc.channel_id = $2
                  ))
                "#,
                crate::pricing::JOB_TYPE_SEARCH_UPSERT_PRODUCT,
                channel_id,
            )
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
        }

        tx.commit().await.map_err(db_err)?;
        self.get_resolved_values(scope).await
    }

    async fn load_effective_module_values_tx(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        channel_id: Option<Uuid>,
        store_id: Option<Uuid>,
        module_id: &str,
    ) -> Result<BTreeMap<String, serde_json::Value>, GelyanError> {
        let rows = sqlx::query!(
            r#"
            SELECT path, scope_type, scope_id, is_secret, value_json, encrypted_value
            FROM (
                SELECT DISTINCT ON (path)
                       path, scope_type, scope_id, is_secret, value_json, encrypted_value,
                       CASE scope_type WHEN 'store' THEN 0 WHEN 'channel' THEN 1 ELSE 2 END AS rank
                FROM config_values
                WHERE module_id = $1
                  AND (
                      (scope_type = 'global' AND scope_id IS NULL)
                      OR ($2::uuid IS NOT NULL AND scope_type = 'channel' AND scope_id = $2)
                      OR ($3::uuid IS NOT NULL AND scope_type = 'store' AND scope_id = $3)
                  )
                ORDER BY path, rank
            ) effective
            "#,
            module_id,
            channel_id,
            store_id,
        )
        .fetch_all(&mut **tx)
        .await
        .map_err(db_err)?;

        let mut merged = BTreeMap::new();
        for row in rows {
            if row.is_secret {
                if let Some(blob) = row.encrypted_value {
                    let row_scope = match (row.scope_type.as_str(), row.scope_id) {
                        ("global", None) => Scope::Global,
                        ("channel", Some(id)) => Scope::Channel(id),
                        ("store", Some(id)) => Scope::Store(id),
                        _ => continue,
                    };
                    let aad = config_aad(row_scope, module_id, &row.path);
                    // A secret that cannot be decrypted counts as absent here, so the merchant
                    // can still disable the module or enter the secret again (P14C-004).
                    let Some(secret) = self
                        .master_key
                        .decrypt(&blob, &aad)
                        .ok()
                        .and_then(|plain| String::from_utf8(plain).ok())
                    else {
                        tracing::warn!(module_id, "stored secret cannot be decrypted");
                        continue;
                    };
                    merged.insert(row.path, serde_json::Value::String(secret));
                }
            } else if let Some(v) = row.value_json {
                merged.insert(row.path, v);
            }
        }
        Ok(merged)
    }
}

const fn scope_allows_override(section_max_level: ScopeLevel, target: ScopeLevel) -> bool {
    match section_max_level {
        ScopeLevel::Global => matches!(target, ScopeLevel::Global),
        ScopeLevel::Channel => matches!(target, ScopeLevel::Global | ScopeLevel::Channel),
        ScopeLevel::Store => true,
    }
}

async fn delete_override_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    scope: Scope,
    module_id: &str,
    path: &str,
) -> Result<(), GelyanError> {
    let scope_id = scope.id();
    sqlx::query!(
        r#"
        DELETE FROM config_values
        WHERE scope_type = $1
          AND COALESCE(scope_id, '00000000-0000-0000-0000-000000000000'::uuid)
              = COALESCE($2::uuid, '00000000-0000-0000-0000-000000000000'::uuid)
          AND module_id = $3
          AND path = $4
        "#,
        scope.scope_type(),
        scope_id,
        module_id,
        path,
    )
    .execute(&mut **tx)
    .await
    .map_err(db_err)?;
    Ok(())
}

async fn upsert_plain_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    scope: Scope,
    module_id: &str,
    path: &str,
    value_json: &serde_json::Value,
) -> Result<(), GelyanError> {
    let scope_id = scope.id();
    sqlx::query!(
        r#"
        INSERT INTO config_values (
            scope_type, scope_id, module_id, path, value_json, is_secret, encrypted_value, updated_at
        )
        VALUES ($1, $2, $3, $4, $5, FALSE, NULL, now())
        ON CONFLICT (
            scope_type,
            COALESCE(scope_id, '00000000-0000-0000-0000-000000000000'::uuid),
            module_id,
            path
        )
        DO UPDATE SET
            value_json = EXCLUDED.value_json,
            is_secret = FALSE,
            encrypted_value = NULL,
            updated_at = now()
        "#,
        scope.scope_type(),
        scope_id,
        module_id,
        path,
        value_json,
    )
    .execute(&mut **tx)
    .await
    .map_err(db_err)?;
    Ok(())
}

async fn upsert_secret_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    scope: Scope,
    module_id: &str,
    path: &str,
    encrypted_value: &[u8],
) -> Result<(), GelyanError> {
    let scope_id = scope.id();
    sqlx::query!(
        r#"
        INSERT INTO config_values (
            scope_type, scope_id, module_id, path, value_json, is_secret, encrypted_value, updated_at
        )
        VALUES ($1, $2, $3, $4, NULL, TRUE, $5, now())
        ON CONFLICT (
            scope_type,
            COALESCE(scope_id, '00000000-0000-0000-0000-000000000000'::uuid),
            module_id,
            path
        )
        DO UPDATE SET
            value_json = NULL,
            is_secret = TRUE,
            encrypted_value = EXCLUDED.encrypted_value,
            updated_at = now()
        "#,
        scope.scope_type(),
        scope_id,
        module_id,
        path,
        encrypted_value,
    )
    .execute(&mut **tx)
    .await
    .map_err(db_err)?;
    Ok(())
}

#[async_trait]
impl ConfigResolver for ConfigService {
    async fn get_value(
        &self,
        scope: Scope,
        module_id: &str,
        path: &str,
    ) -> Result<Option<serde_json::Value>, GelyanError> {
        let (channel_id, store_id) = self.resolve_scope_chain(scope).await?;
        let rows = sqlx::query!(
            r#"
            SELECT scope_type, value_json, is_secret
            FROM config_values
            WHERE module_id = $1
              AND path = $2
              AND (
                  (scope_type = 'global' AND scope_id IS NULL)
                  OR ($3::uuid IS NOT NULL AND scope_type = 'channel' AND scope_id = $3)
                  OR ($4::uuid IS NOT NULL AND scope_type = 'store' AND scope_id = $4)
              )
            "#,
            module_id,
            path,
            channel_id,
            store_id,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)?;

        let chosen = rows
            .iter()
            .find(|r| r.scope_type == "store")
            .or_else(|| rows.iter().find(|r| r.scope_type == "channel"))
            .or_else(|| rows.iter().find(|r| r.scope_type == "global"));

        if let Some(row) = chosen {
            if row.is_secret {
                return Err(GelyanError::Internal {
                    message: format!(
                        "config field '{module_id}.{path}' is a secret; use get_secret()"
                    ),
                });
            }
            return Ok(row.value_json.clone());
        }

        Ok(self
            .find_field(module_id, path)
            .and_then(|(_, f)| f.default_value.clone()))
    }

    async fn get_module_values(
        &self,
        scope: Scope,
        module_id: &str,
    ) -> Result<BTreeMap<String, serde_json::Value>, GelyanError> {
        let (channel_id, store_id) = self.resolve_scope_chain(scope).await?;
        let rows = sqlx::query!(
            r#"
            SELECT path, value_json AS "value_json!"
            FROM (
                SELECT DISTINCT ON (path) path, value_json,
                       CASE scope_type WHEN 'store' THEN 0 WHEN 'channel' THEN 1 ELSE 2 END AS rank
                FROM config_values
                WHERE module_id = $1
                  AND is_secret = FALSE
                  AND value_json IS NOT NULL
                  AND (
                      (scope_type = 'global' AND scope_id IS NULL)
                      OR ($2::uuid IS NOT NULL AND scope_type = 'channel' AND scope_id = $2)
                      OR ($3::uuid IS NOT NULL AND scope_type = 'store' AND scope_id = $3)
                  )
                ORDER BY path, rank
            ) effective
            "#,
            module_id,
            channel_id,
            store_id,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)?;

        Ok(rows.into_iter().map(|r| (r.path, r.value_json)).collect())
    }

    async fn get_secret(
        &self,
        scope: Scope,
        module_id: &str,
        path: &str,
    ) -> Result<Option<String>, GelyanError> {
        let (channel_id, store_id) = self.resolve_scope_chain(scope).await?;
        let rows = sqlx::query!(
            r#"
            SELECT scope_type, scope_id, is_secret, encrypted_value
            FROM config_values
            WHERE module_id = $1
              AND path = $2
              AND (
                  (scope_type = 'global' AND scope_id IS NULL)
                  OR ($3::uuid IS NOT NULL AND scope_type = 'channel' AND scope_id = $3)
                  OR ($4::uuid IS NOT NULL AND scope_type = 'store' AND scope_id = $4)
              )
            "#,
            module_id,
            path,
            channel_id,
            store_id,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)?;

        let chosen = rows
            .iter()
            .find(|r| r.scope_type == "store")
            .or_else(|| rows.iter().find(|r| r.scope_type == "channel"))
            .or_else(|| rows.iter().find(|r| r.scope_type == "global"));

        let Some(row) = chosen else {
            return Ok(None);
        };

        let Some(blob) = &row.encrypted_value else {
            return Ok(None);
        };

        let row_scope = match (row.scope_type.as_str(), row.scope_id) {
            ("global", None) => Scope::Global,
            ("channel", Some(id)) => Scope::Channel(id),
            ("store", Some(id)) => Scope::Store(id),
            _ => {
                return Err(GelyanError::Internal {
                    message: "invalid scope row in config_values".to_owned(),
                });
            }
        };

        let aad = config_aad(row_scope, module_id, path);
        let plaintext = self.master_key.decrypt(blob, &aad)?;
        let secret = String::from_utf8(plaintext).map_err(|_| GelyanError::Internal {
            message: "decrypted secret is not valid UTF-8".to_owned(),
        })?;
        Ok(Some(secret))
    }

    /// One query reads every value and secret of the module along the scope chain, so a profile
    /// never mixes two saved versions (P14C-012). A secret that cannot be decrypted is reported,
    /// not raised (P14C-004).
    async fn get_module_profile(
        &self,
        scope: Scope,
        module_id: &str,
        secret_paths: &[&str],
    ) -> Result<ModuleProfile, GelyanError> {
        type ProfileRow = (
            String,
            Option<Uuid>,
            String,
            bool,
            Option<serde_json::Value>,
            Option<Vec<u8>>,
        );
        let (channel_id, store_id) = self.resolve_scope_chain(scope).await?;
        let rows: Vec<ProfileRow> = sqlx::query_as(
            r#"
            SELECT scope_type, scope_id, path, is_secret, value_json, encrypted_value
            FROM config_values
            WHERE module_id = $1
              AND (
                  (scope_type = 'global' AND scope_id IS NULL)
                  OR ($2::uuid IS NOT NULL AND scope_type = 'channel' AND scope_id = $2)
                  OR ($3::uuid IS NOT NULL AND scope_type = 'store' AND scope_id = $3)
              )
            "#,
        )
        .bind(module_id)
        .bind(channel_id)
        .bind(store_id)
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)?;
        let rank = |scope_type: &str| match scope_type {
            "store" => 0,
            "channel" => 1,
            _ => 2,
        };
        // Most specific row first, as in `get_module_values` and `get_secret`.
        let mut rows = rows;
        rows.sort_by_key(|row| rank(&row.0));
        let mut profile = ModuleProfile::default();
        let mut secret_seen = BTreeSet::new();
        for (scope_type, scope_id, path, is_secret, value_json, encrypted) in rows {
            if !is_secret {
                if let Some(value) = value_json {
                    profile.values.entry(path).or_insert(value);
                }
                continue;
            }
            if !secret_paths.contains(&path.as_str()) || !secret_seen.insert(path.clone()) {
                continue;
            }
            let Some(blob) = encrypted else {
                continue;
            };
            let row_scope = match (scope_type.as_str(), scope_id) {
                ("global", None) => Scope::Global,
                ("channel", Some(id)) => Scope::Channel(id),
                ("store", Some(id)) => Scope::Store(id),
                _ => {
                    return Err(GelyanError::Internal {
                        message: "invalid scope row in config_values".to_owned(),
                    });
                }
            };
            let aad = config_aad(row_scope, module_id, &path);
            let secret = self
                .master_key
                .decrypt(&blob, &aad)
                .ok()
                .and_then(|plain| String::from_utf8(plain).ok())
                .map_or(ProfileSecret::Unreadable, ProfileSecret::Present);
            profile.secrets.insert(path, secret);
        }
        Ok(profile)
    }

    async fn list_secret_values_all_scopes(
        &self,
        module_id: &str,
        path: &str,
    ) -> Result<Vec<(Scope, String)>, GelyanError> {
        let rows = sqlx::query!(
            r#"
            SELECT scope_type, scope_id, encrypted_value
            FROM config_values
            WHERE module_id = $1
              AND path = $2
              AND is_secret = TRUE
              AND encrypted_value IS NOT NULL
            ORDER BY CASE scope_type WHEN 'global' THEN 0 WHEN 'channel' THEN 1 ELSE 2 END, scope_id ASC
            "#,
            module_id,
            path,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)?;

        let mut results = Vec::with_capacity(rows.len());
        for row in rows {
            let Some(blob) = row.encrypted_value else {
                continue;
            };
            let row_scope = match (row.scope_type.as_str(), row.scope_id) {
                ("global", None) => Scope::Global,
                ("channel", Some(id)) => Scope::Channel(id),
                ("store", Some(id)) => Scope::Store(id),
                _ => continue,
            };
            let aad = config_aad(row_scope, module_id, path);
            let plaintext = self.master_key.decrypt(&blob, &aad)?;
            let secret = String::from_utf8(plaintext).map_err(|_| GelyanError::Internal {
                message: "decrypted secret is not valid UTF-8".to_owned(),
            })?;
            results.push((row_scope, secret));
        }
        Ok(results)
    }
}

fn db_err(err: sqlx::Error) -> GelyanError {
    tracing::error!(error = %err, "config_values database error");
    GelyanError::Internal {
        message: format!("database error: {err}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn master_key_encrypt_decrypt_round_trip_and_aad_tamper_detection() {
        let key =
            MasterKey::parse("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef")
                .expect("64-char hex key must parse");

        let aad_a = config_aad(Scope::Global, "search_meilisearch", "api_key");
        let aad_b = config_aad(Scope::Global, "other_module", "api_key");

        let blob = key
            .encrypt(b"super-secret-api-key", &aad_a)
            .expect("encrypt must succeed");
        assert!(!blob.windows(5).any(|w| w == b"super"));

        let recovered = key.decrypt(&blob, &aad_a).expect("decrypt must succeed");
        assert_eq!(recovered, b"super-secret-api-key");

        // Swapping ciphertext to another field/scope (different AAD) MUST fail authentication!
        assert!(key.decrypt(&blob, &aad_b).is_err());

        // Wrong key MUST fail authentication!
        let other_key = MasterKey::generate();
        assert!(other_key.decrypt(&blob, &aad_a).is_err());
    }

    #[test]
    fn master_key_rejects_short_or_malformed_inputs() {
        assert!(MasterKey::parse("").is_err());
        assert!(MasterKey::parse("short").is_err());
        assert!(MasterKey::parse("zzzzzzzz").is_err());

        let b64 = BASE64_STD.encode([7_u8; 32]);
        assert!(MasterKey::parse(&b64).is_ok());
    }
}
