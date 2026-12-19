//! Admin authentication (`admin_users`), OWASP `Argon2id` password hashing,
//! brute-force lockout, and PostgreSQL-backed sessions (`sessions`).

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv6Addr};

use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::{Algorithm, Argon2, Params, Version};
use gelyan_types::GelyanError;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

use crate::cart::{generate_opaque_token, hash_opaque_token};

/// Minimum password length enforced when creating Admin accounts.
pub const MIN_ADMIN_PASSWORD_LEN: usize = 12;

/// Maximum consecutive failed logins before temporary lockout triggers.
pub const MAX_FAILED_LOGIN_ATTEMPTS: i32 = 5;

/// Temporary lockout window after [`MAX_FAILED_LOGIN_ATTEMPTS`] failures.
pub const LOCKOUT_DURATION_MINUTES: i64 = 15;

/// Default Admin session TTL in hours.
pub const DEFAULT_ADMIN_SESSION_TTL_HOURS: i64 = 12;

/// Allowed Admin role codes in P0/P1.
pub const ALLOWED_ADMIN_ROLES: &[&str] = &["super_admin", "admin", "operator"];

/// Roles allowed to change module configuration (payment details such as the IBAN, secrets…).
///
/// Full multi-role RBAC lands in P2; until then `operator` handles day-to-day catalog & order
/// operations (products, prices/promos, stock, media, categories, orders) while having
/// **read-only** access to module configuration and catalog schema (attribute definitions,
/// attribute options, attribute sets, and store root category).
pub const CONFIG_WRITE_ROLES: &[&str] = &["super_admin", "admin"];

/// Roles allowed to mutate catalog schema definitions (`attribute_definitions`,
/// `attribute_options`, `attribute_sets`) and store root category assignment.
pub const CATALOG_SCHEMA_WRITE_ROLES: &[&str] = &["super_admin", "admin"];

/// Permission « Catalogue — import » (P1.4d): upload a Magento product export, map its values
/// and write it into the catalogue. An import can create or change thousands of products,
/// prices and categories at once, so `operator` has no access.
pub const CATALOG_IMPORT_ROLES: &[&str] = &["super_admin", "admin"];

/// Whether `role_code` holds the « Catalogue — import » permission.
#[must_use]
pub fn can_import_catalog(role_code: &str) -> bool {
    CATALOG_IMPORT_ROLES.contains(&role_code)
}

/// Roles allowed to execute sensitive financial payment & refund operations (`M11`, `S2`:
/// bank-transfer fund confirmation, late bank-transfer refund recovery, and manual refund
/// settlement). A dedicated `finance` role will arrive with full multi-role RBAC in P2.
pub const PAYMENT_WRITE_ROLES: &[&str] = &["super_admin", "admin"];

/// Roles allowed to read the transactional mail queue (recipient addresses, private delivery
/// diagnostics) and to retry a delivery (P1.3a review #13). `operator` has no access: the
/// queue exposes personal data and a retry re-sends a message to a customer. Every Admin is
/// global until P2 RBAC introduces per-store assignments.
pub const MAIL_QUEUE_ROLES: &[&str] = &["super_admin", "admin"];

/// Roles allowed to manage Marketing cart price rules, coupon batches, exports, and simulations (P1.4e).
pub const MARKETING_RULES_ROLES: &[&str] = &["super_admin", "admin"];

/// Permission « Contenu CMS » (P1.4g): edit and publish legal/help page versions. Reading the
/// page list stays open to every Admin; publishing legal text needs an administrator.
pub const CMS_CONTENT_ROLES: &[&str] = &["super_admin", "admin"];

/// Permission « Expéditions — étiquettes » (P1.4h): request, retry, void and download carrier
/// labels. Creating a label registers a billable parcel with the carrier, so `operator` has no
/// access; every admin may still read the label states in the order's shipments panel.
pub const SHIPMENT_LABEL_ROLES: &[&str] = &["super_admin", "admin"];

/// Whether `role_code` holds the « Expéditions — étiquettes » permission.
#[must_use]
pub fn can_manage_shipment_labels(role_code: &str) -> bool {
    SHIPMENT_LABEL_ROLES.contains(&role_code)
}

/// Whether `role_code` may create, edit and publish CMS content.
#[must_use]
pub fn can_manage_cms(role_code: &str) -> bool {
    CMS_CONTENT_ROLES.contains(&role_code)
}

/// Roles allowed to read the contact messages of a store. Addresses are masked for roles
/// without the customer-data permission (`can_manage_customers`).
pub const CONTACT_MESSAGE_ROLES: &[&str] = &["super_admin", "admin", "operator"];

/// Whether `role_code` may read the contact messages queue.
#[must_use]
pub fn can_view_contact_messages(role_code: &str) -> bool {
    CONTACT_MESSAGE_ROLES.contains(&role_code)
}

/// Whether `role_code` may mark a contact message handled.
#[must_use]
pub fn can_handle_contact_messages(role_code: &str) -> bool {
    CONTACT_MESSAGE_ROLES.contains(&role_code)
}

/// Whether `role_code` may read the mail queue and retry a delivery.
#[must_use]
pub fn can_manage_mail_queue(role_code: &str) -> bool {
    MAIL_QUEUE_ROLES.contains(&role_code)
}

/// Whether `role_code` may read and manage Marketing cart price rules & coupons (P1.4e).
#[must_use]
pub fn can_manage_marketing_rules(role_code: &str) -> bool {
    MARKETING_RULES_ROLES.contains(&role_code)
}

/// Whether `role_code` may modify `config_values`.
#[must_use]
pub fn can_write_config(role_code: &str) -> bool {
    CONFIG_WRITE_ROLES.contains(&role_code)
}

/// Whether `role_code` may modify catalog schema (`attribute_definitions`, `attribute_options`,
/// `attribute_sets`, `stores.root_category_id`).
#[must_use]
pub fn can_write_catalog_schema(role_code: &str) -> bool {
    CATALOG_SCHEMA_WRITE_ROLES.contains(&role_code)
}

/// Whether `role_code` may confirm received bank-transfer funds or manage payment refunds (`M11`, `S2`).
#[must_use]
pub fn can_write_payments(role_code: &str) -> bool {
    PAYMENT_WRITE_ROLES.contains(&role_code)
}

/// Public representation of an authenticated Admin user (never includes `password_hash`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminUserView {
    pub id: Uuid,
    pub email: String,
    pub first_name: String,
    pub last_name: String,
    pub role_code: String,
    pub is_active: bool,
    pub last_login_at: Option<OffsetDateTime>,
    pub created_at: OffsetDateTime,
}

/// Authenticated Admin session context returned after verifying the `HttpOnly` session cookie.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthenticatedAdminSession {
    pub session_id: Uuid,
    pub expires_at: OffsetDateTime,
    pub admin: AdminUserView,
}

/// Outcome returned by [`authenticate_admin`], containing the raw opaque session token
/// (to set in the `HttpOnly` cookie — never stored in plaintext in PostgreSQL).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdminLoginResult {
    pub session_token: String,
    pub session_id: Uuid,
    pub expires_at: OffsetDateTime,
    pub admin: AdminUserView,
}

/// Input payload for creating an Admin account (used by `gelyan-cli admin create` and tests).
#[derive(Debug, Clone)]
pub struct CreateAdminInput {
    pub email: String,
    pub password: String,
    pub first_name: String,
    pub last_name: String,
    pub role_code: String,
}

/// The single source of the `Argon2id` cost parameters (OWASP baseline: m = 19 MiB, t = 2,
/// p = 1). Changing them makes [`needs_rehash`] upgrade stored hashes at the next sign-in.
pub const ARGON2_M_COST_KIB: u32 = 19_456;
/// See [`ARGON2_M_COST_KIB`].
pub const ARGON2_T_COST: u32 = 2;
/// See [`ARGON2_M_COST_KIB`].
pub const ARGON2_P_COST: u32 = 1;

fn argon2_params() -> Params {
    Params::new(ARGON2_M_COST_KIB, ARGON2_T_COST, ARGON2_P_COST, None)
        .unwrap_or_else(|_| Params::default())
}

fn argon2_hasher() -> Argon2<'static> {
    Argon2::new(Algorithm::Argon2id, Version::V0x13, argon2_params())
}

/// Whether a stored hash was produced with other parameters (or another algorithm) and should
/// be replaced after a successful verification.
#[must_use]
pub fn needs_rehash(phc_hash: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(phc_hash) else {
        return true;
    };
    if parsed.algorithm.as_str() != "argon2id" || parsed.version != Some(0x13) {
        return true;
    }
    let Ok(params) = Params::try_from(&parsed) else {
        return true;
    };
    params.m_cost() != ARGON2_M_COST_KIB
        || params.t_cost() != ARGON2_T_COST
        || params.p_cost() != ARGON2_P_COST
}

/// Hash a plaintext password with `Argon2id` and a 128-bit CSPRNG salt.
pub fn hash_password(password: &str) -> Result<String, GelyanError> {
    let mut salt_bytes = [0_u8; 16];
    rand::rng().fill_bytes(&mut salt_bytes);
    let salt = SaltString::encode_b64(&salt_bytes).map_err(|err| GelyanError::Internal {
        message: format!("failed to encode Argon2id salt: {err}"),
    })?;
    let hash = argon2_hasher()
        .hash_password(password.as_bytes(), &salt)
        .map_err(|err| GelyanError::Internal {
            message: format!("Argon2id password hashing failed: {err}"),
        })?;
    Ok(hash.to_string())
}

/// Verify a plaintext password against a stored `Argon2id` PHC string in constant time.
#[must_use]
pub fn verify_password(password: &str, phc_hash: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(phc_hash) else {
        return false;
    };
    argon2_hasher()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

/// Dummy PHC hash verified when an email is unknown so login response timing does not
/// reveal whether an Admin account exists.
pub(crate) const DUMMY_ARGON2ID_HASH: &str = "$argon2id$v=19$m=19456,t=2,p=1$AAAAAAAAAAAAAAAAAAAAAA$AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

/// Create a new Admin user with validated email, role, and `Argon2id` password hash.
///
/// Enforces case-insensitive email uniqueness (`idx_admin_users_email_lower`).
pub async fn create_admin_user(
    pool: &PgPool,
    input: &CreateAdminInput,
) -> Result<AdminUserView, GelyanError> {
    let email = input.email.trim();
    let first_name = input.first_name.trim();
    let last_name = input.last_name.trim();
    let role_code = input.role_code.trim();

    let mut fields = BTreeMap::new();
    if email.is_empty()
        || !email.contains('@')
        || email.starts_with('@')
        || email.ends_with('@')
        || email.chars().any(char::is_whitespace)
    {
        fields.insert(
            "email".to_owned(),
            vec!["must be a valid email address".to_owned()],
        );
    }
    if first_name.is_empty() {
        fields.insert(
            "first_name".to_owned(),
            vec!["must not be empty".to_owned()],
        );
    }
    if last_name.is_empty() {
        fields.insert("last_name".to_owned(), vec!["must not be empty".to_owned()]);
    }
    if !ALLOWED_ADMIN_ROLES.contains(&role_code) {
        fields.insert(
            "role_code".to_owned(),
            vec![format!(
                "must be one of: {}",
                ALLOWED_ADMIN_ROLES.join(", ")
            )],
        );
    }
    if input.password.chars().count() < MIN_ADMIN_PASSWORD_LEN {
        fields.insert(
            "password".to_owned(),
            vec![format!(
                "must be at least {MIN_ADMIN_PASSWORD_LEN} characters long"
            )],
        );
    }

    if !fields.is_empty() {
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "invalid admin user parameters".to_owned(),
            fields,
        });
    }

    let password_hash = hash_password(&input.password)?;

    let res = sqlx::query!(
        r#"
        INSERT INTO admin_users (email, password_hash, first_name, last_name, role_code)
        VALUES ($1, $2, $3, $4, $5)
        RETURNING id, email, first_name, last_name, role_code, is_active, last_login_at, created_at
        "#,
        email,
        password_hash,
        first_name,
        last_name,
        role_code,
    )
    .fetch_one(pool)
    .await;

    match res {
        Ok(row) => Ok(AdminUserView {
            id: row.id,
            email: row.email,
            first_name: row.first_name,
            last_name: row.last_name,
            role_code: row.role_code,
            is_active: row.is_active,
            last_login_at: row.last_login_at,
            created_at: row.created_at,
        }),
        Err(sqlx::Error::Database(ref db_err_info))
            if db_err_info.code().as_deref() == Some("23505")
                && db_err_info.constraint() == Some("idx_admin_users_email_lower") =>
        {
            Err(GelyanError::Conflict {
                code: "admin_email_already_exists".to_owned(),
                message: format!("an admin user with email '{email}' already exists"),
            })
        }
        Err(err) => Err(db_err(err)),
    }
}

/// Bounds concurrent `Argon2id` verifications (each costs ~19 MiB and tens of ms of CPU) so a
/// login burst can neither exhaust memory nor monopolize the blocking thread pool.
fn argon2_permits() -> &'static tokio::sync::Semaphore {
    static PERMITS: std::sync::OnceLock<tokio::sync::Semaphore> = std::sync::OnceLock::new();
    PERMITS.get_or_init(|| {
        let cpus = std::thread::available_parallelism().map_or(2, std::num::NonZeroUsize::get);
        tokio::sync::Semaphore::new(cpus.clamp(2, 8))
    })
}

/// Verify a password on the blocking thread pool (never on an async runtime worker thread),
/// bounded by [`argon2_permits`].
pub async fn verify_password_off_runtime(
    password: &str,
    phc_hash: &str,
) -> Result<bool, GelyanError> {
    let _permit = argon2_permits()
        .acquire()
        .await
        .map_err(|_| GelyanError::Internal {
            message: "Argon2id verification semaphore closed".to_owned(),
        })?;
    let password = password.to_owned();
    let phc_hash = phc_hash.to_owned();
    tokio::task::spawn_blocking(move || verify_password(&password, &phc_hash))
        .await
        .map_err(|err| GelyanError::Internal {
            message: format!("Argon2id verification task failed: {err}"),
        })
}

/// Hash a password on the blocking thread pool, bounded by the same semaphore as verification.
pub async fn hash_password_off_runtime(password: &str) -> Result<String, GelyanError> {
    let _permit = argon2_permits()
        .acquire()
        .await
        .map_err(|_| GelyanError::Internal {
            message: "Argon2id hashing semaphore closed".to_owned(),
        })?;
    let password = password.to_owned();
    tokio::task::spawn_blocking(move || hash_password(&password))
        .await
        .map_err(|err| GelyanError::Internal {
            message: format!("Argon2id hashing task failed: {err}"),
        })?
}

fn invalid_credentials() -> GelyanError {
    GelyanError::Unauthorized {
        message: "invalid email or password".to_owned(),
    }
}

/// Normalize an optional client IP into a canonical PostgreSQL `CIDR` bucket key for per-`(account, IP)`
/// brute-force lockout (`S7`):
/// - IPv4 (and IPv4-mapped IPv6 `::ffff:a.b.c.d`) → exact `/32` host
/// - IPv6 → `/64` prefix so rotating host bits inside one allocation shares the same lockout bucket
/// - `None` (non-TCP callers / unit tests without peer IP) → `0.0.0.0/0` fallback bucket
#[must_use]
pub fn normalize_lockout_ip_cidr(ip_address: Option<IpAddr>) -> String {
    match ip_address.as_ref().map(IpAddr::to_canonical) {
        Some(IpAddr::V4(v4)) => format!("{v4}/32"),
        Some(IpAddr::V6(v6)) => {
            let prefix = Ipv6Addr::from(u128::from(v6) & 0xFFFF_FFFF_FFFF_FFFF_0000_0000_0000_0000);
            format!("{prefix}/64")
        }
        None => "0.0.0.0/0".to_owned(),
    }
}

/// Authenticate an Admin user by case-insensitive email and password, enforcing per-`(account, IP)`
/// brute-force lockout (`MAX_FAILED_LOGIN_ATTEMPTS`, `S7`) and issuing a PostgreSQL-backed SHA-256
/// hashed session.
///
/// Security properties:
/// - `Argon2id` runs on the blocking pool, OUTSIDE any SQL transaction or row lock.
/// - Unknown, inactive, and locked accounts all return the same `401` after an equal-cost
///   dummy verification, so responses never reveal whether an account exists or is locked.
/// - Automatic failed-login lockouts are scoped to `(admin_user_id, client_ip)` in
///   `admin_login_lockouts` so an attacker from one IP cannot lock out the legitimate admin
///   from another IP (a manual DB-level `admin_users.locked_until` override is still honored).
pub async fn authenticate_admin(
    pool: &PgPool,
    email: &str,
    password: &str,
    ip_address: Option<IpAddr>,
    user_agent: Option<&str>,
    session_ttl_hours: i64,
) -> Result<AdminLoginResult, GelyanError> {
    let trimmed_email = email.trim();
    if trimmed_email.is_empty() || password.is_empty() {
        return Err(invalid_credentials());
    }
    let lockout_cidr = normalize_lockout_ip_cidr(ip_address);

    // 1. Read the account & per-(account, IP) lockout state WITHOUT any lock or open transaction.
    let candidate = sqlx::query!(
        r#"
        SELECT
            u.id,
            u.password_hash,
            u.is_active,
            u.locked_until AS manual_locked_until,
            l.locked_until AS "ip_locked_until?",
            now() AS "db_now!"
        FROM admin_users u
        LEFT JOIN admin_login_lockouts l
          ON l.admin_user_id = u.id
         AND l.client_ip = $2::text::cidr
        WHERE LOWER(u.email) = LOWER($1)
        "#,
        trimmed_email,
        lockout_cidr,
    )
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;

    let Some(candidate) = candidate else {
        let _ = verify_password_off_runtime(password, DUMMY_ARGON2ID_HASH).await?;
        return Err(invalid_credentials());
    };
    let is_locked = candidate
        .manual_locked_until
        .is_some_and(|until| until > candidate.db_now)
        || candidate
            .ip_locked_until
            .is_some_and(|until| until > candidate.db_now);
    if !candidate.is_active || is_locked {
        let _ = verify_password_off_runtime(password, DUMMY_ARGON2ID_HASH).await?;
        if is_locked {
            tracing::warn!(
                target: "gelyan::audit",
                admin_id = %candidate.id,
                ip = ?ip_address,
                lockout_cidr = %lockout_cidr,
                "admin login rejected: account/IP temporarily locked"
            );
        }
        return Err(invalid_credentials());
    }

    // 2. Expensive verification off the async runtime, with no DB connection held.
    let password_ok = verify_password_off_runtime(password, &candidate.password_hash).await?;

    // 3. Short transaction: re-read under lock and apply the outcome on the FRESH rows.
    let mut tx = pool.begin().await.map_err(db_err)?;
    let user = sqlx::query!(
        r#"
        SELECT
            id,
            email,
            password_hash,
            first_name,
            last_name,
            role_code,
            is_active,
            locked_until,
            last_login_at,
            created_at,
            now() AS "db_now!"
        FROM admin_users
        WHERE id = $1
        FOR UPDATE
        "#,
        candidate.id,
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_err)?;

    let Some(user) = user else {
        tx.rollback().await.map_err(db_err)?;
        return Err(invalid_credentials());
    };
    let ip_lockout = sqlx::query!(
        r#"
        SELECT failed_login_attempts, locked_until
        FROM admin_login_lockouts
        WHERE admin_user_id = $1
          AND client_ip = $2::text::cidr
        FOR UPDATE
        "#,
        user.id,
        lockout_cidr,
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_err)?;

    let locked_now = user.locked_until.is_some_and(|until| until > user.db_now)
        || ip_lockout
            .as_ref()
            .and_then(|row| row.locked_until)
            .is_some_and(|until| until > user.db_now);
    // A password change, deactivation, or concurrent lockout between steps 2 and 3 invalidates
    // the verification result.
    let still_valid = password_ok
        && user.is_active
        && !locked_now
        && user.password_hash == candidate.password_hash;

    if !still_valid {
        if !user.is_active || locked_now {
            tx.rollback().await.map_err(db_err)?;
            return Err(invalid_credentials());
        }

        // Reset counter if a previous lockout already elapsed before incrementing.
        let base_attempts = match ip_lockout {
            Some(row) if row.locked_until.is_none() => row.failed_login_attempts,
            _ => 0,
        };
        let next_attempts = base_attempts.saturating_add(1);
        let new_locked_until = (next_attempts >= MAX_FAILED_LOGIN_ATTEMPTS)
            .then(|| user.db_now + Duration::minutes(LOCKOUT_DURATION_MINUTES));

        sqlx::query!(
            r#"
            INSERT INTO admin_login_lockouts (
                admin_user_id, client_ip, failed_login_attempts, locked_until, updated_at
            )
            VALUES ($1, $2::text::cidr, $3, $4, now())
            ON CONFLICT (admin_user_id, client_ip) DO UPDATE
            SET failed_login_attempts = EXCLUDED.failed_login_attempts,
                locked_until = EXCLUDED.locked_until,
                updated_at = now()
            "#,
            user.id,
            lockout_cidr,
            next_attempts,
            new_locked_until,
        )
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
        tx.commit().await.map_err(db_err)?;

        tracing::warn!(
            target: "gelyan::audit",
            admin_id = %user.id,
            ip = ?ip_address,
            lockout_cidr = %lockout_cidr,
            failed_attempts = next_attempts,
            locked = new_locked_until.is_some(),
            "admin login failed"
        );
        return Err(invalid_credentials());
    }

    let ttl_hours = session_ttl_hours.clamp(1, 24 * 30);
    let expires_at = user.db_now + Duration::hours(ttl_hours);
    let (session_token, token_hash) = generate_opaque_token();
    let ip_str = ip_address.map(|ip| ip.to_string());
    let ua_trimmed = user_agent
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(512).collect::<String>());

    sqlx::query!(
        r#"
        DELETE FROM admin_login_lockouts
        WHERE admin_user_id = $1
          AND client_ip = $2::text::cidr
        "#,
        user.id,
        lockout_cidr,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    sqlx::query!(
        r#"
        UPDATE admin_users
        SET failed_login_attempts = 0,
            locked_until = NULL,
            last_login_at = now(),
            updated_at = now()
        WHERE id = $1
        "#,
        user.id,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    let session_id: Uuid = sqlx::query_scalar!(
        r#"
        INSERT INTO sessions (token_hash, subject_type, subject_id, ip_address, user_agent, expires_at)
        VALUES ($1, 'admin', $2, $3::text::inet, $4, $5)
        RETURNING id
        "#,
        token_hash,
        user.id,
        ip_str.as_deref(),
        ua_trimmed.as_deref(),
        expires_at,
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;

    tx.commit().await.map_err(db_err)?;

    tracing::info!(
        target: "gelyan::audit",
        admin_id = %user.id,
        session_id = %session_id,
        ip = ?ip_address,
        "admin login succeeded"
    );

    Ok(AdminLoginResult {
        session_token,
        session_id,
        expires_at,
        admin: AdminUserView {
            id: user.id,
            email: user.email,
            first_name: user.first_name,
            last_name: user.last_name,
            role_code: user.role_code,
            is_active: user.is_active,
            last_login_at: Some(user.db_now),
            created_at: user.created_at,
        },
    })
}

/// Resolve an active, non-revoked, non-expired Admin session from a raw session cookie token.
pub async fn verify_admin_session(
    pool: &PgPool,
    raw_token: &str,
) -> Result<Option<AuthenticatedAdminSession>, GelyanError> {
    let trimmed = raw_token.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let token_hash = hash_opaque_token(trimmed);

    let row = sqlx::query!(
        r#"
        SELECT
            s.id AS session_id,
            s.expires_at,
            u.id AS admin_id,
            u.email,
            u.first_name,
            u.last_name,
            u.role_code,
            u.is_active,
            u.last_login_at,
            u.created_at
        FROM sessions s
        JOIN admin_users u ON u.id = s.subject_id
        WHERE s.token_hash = $1
          AND s.subject_type = 'admin'
          AND s.revoked_at IS NULL
          AND s.expires_at > now()
          AND u.is_active = TRUE
        "#,
        token_hash,
    )
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;

    Ok(row.map(|r| AuthenticatedAdminSession {
        session_id: r.session_id,
        expires_at: r.expires_at,
        admin: AdminUserView {
            id: r.admin_id,
            email: r.email,
            first_name: r.first_name,
            last_name: r.last_name,
            role_code: r.role_code,
            is_active: r.is_active,
            last_login_at: r.last_login_at,
            created_at: r.created_at,
        },
    }))
}

/// Revoke an active Admin session by its raw opaque cookie token (idempotent).
pub async fn revoke_admin_session(pool: &PgPool, raw_token: &str) -> Result<bool, GelyanError> {
    let trimmed = raw_token.trim();
    if trimmed.is_empty() {
        return Ok(false);
    }
    let token_hash = hash_opaque_token(trimmed);

    let res = sqlx::query!(
        r#"
        UPDATE sessions
        SET revoked_at = now()
        WHERE token_hash = $1
          AND subject_type = 'admin'
          AND revoked_at IS NULL
        "#,
        token_hash,
    )
    .execute(pool)
    .await
    .map_err(db_err)?;

    Ok(res.rows_affected() > 0)
}

fn db_err(err: sqlx::Error) -> GelyanError {
    tracing::error!(error = %err, "admin auth database error");
    GelyanError::Internal {
        message: format!("database error: {err}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn argon2id_hash_and_verify_round_trip() {
        let hash = hash_password("CorrectHorseBatteryStaple!2026").expect("hash password");
        assert!(hash.starts_with("$argon2id$"));
        assert!(verify_password("CorrectHorseBatteryStaple!2026", &hash));
        assert!(!verify_password("WrongPassword!2026", &hash));
    }

    #[test]
    fn lockout_ip_cidr_normalizes_ipv4_ipv6_and_mapped_addresses() {
        assert_eq!(
            normalize_lockout_ip_cidr(Some("198.51.100.10".parse().unwrap())),
            "198.51.100.10/32"
        );
        // IPv4-mapped IPv6 collapses to the canonical IPv4 /32.
        assert_eq!(
            normalize_lockout_ip_cidr(Some("::ffff:198.51.100.10".parse().unwrap())),
            "198.51.100.10/32"
        );
        // IPv6 addresses in the same /64 share one lockout bucket.
        assert_eq!(
            normalize_lockout_ip_cidr(Some("2001:db8:1:2:abcd:ef01:2345:6789".parse().unwrap())),
            "2001:db8:1:2::/64"
        );
        assert_eq!(normalize_lockout_ip_cidr(None), "0.0.0.0/0");
    }
}
