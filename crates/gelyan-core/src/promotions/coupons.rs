//! Coupon code validation, normalisation, CSPRNG batch generation (`async_jobs`),
//! and spreadsheet-safe CSV export (`docs/specs/cart-price-rules-and-coupons.md §5`).

use std::collections::BTreeMap;

use async_trait::async_trait;
use gelyan_types::GelyanError;
use rand::TryRngCore;
use rand::rngs::OsRng;
use sqlx::{PgPool, Postgres, QueryBuilder};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::orders::format_csv_row;
use crate::worker::{AsyncJobHandler, ClaimedAsyncJob};

use super::types::{CouponFormat, GenerateCouponsInput};

/// Async job type for batch coupon generation (`docs/specs/cart-price-rules-and-coupons.md §5`).
pub const JOB_TYPE_PROMOTIONS_GENERATE_COUPONS: &str = "promotions.generate_coupons";

/// Maximum number of codes generated in a single batch (`§5`).
pub const MAX_COUPON_BATCH_QTY: i32 = 100_000;

/// Default random body length when unspecified (`§5`).
pub const DEFAULT_COUPON_CODE_LENGTH: i32 = 12;

/// Minimum total normalized coupon length (`§5`).
pub const MIN_COUPON_LEN: usize = 4;

/// Maximum total normalized coupon length (`§5`).
pub const MAX_COUPON_LEN: usize = 32;

/// Unambiguous alphanumeric alphabet (excludes `0`, `O`, `1`, `I`, `L`).
pub const ALPHABET_ALPHANUM: &[u8] = b"23456789ABCDEFGHJKMNPQRSTUVWXYZ";
/// Unambiguous uppercase letters alphabet (excludes `O`, `I`, `L`).
pub const ALPHABET_LETTERS: &[u8] = b"ABCDEFGHJKMNPQRSTUVWXYZ";
/// Unambiguous digits alphabet (excludes `0`, `1`).
pub const ALPHABET_DIGITS: &[u8] = b"23456789";

const INSERT_CHUNK_SIZE: usize = 1_000;

/// Return `(raw_trimmed, normalized_upper)` for a coupon code validated against `^[A-Z0-9-]{4,32}$`.
pub fn normalize_coupon_code(raw: &str) -> Result<(String, String), GelyanError> {
    let trimmed = raw.trim();
    let normalized = trimmed.to_ascii_uppercase();
    let len = normalized.len();
    if !(MIN_COUPON_LEN..=MAX_COUPON_LEN).contains(&len)
        || !normalized
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'-')
    {
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "coupon code must be 4 to 32 characters from A-Z, 0-9, and '-'".to_owned(),
            fields: BTreeMap::from([(
                "code".to_owned(),
                vec!["must be 4 to 32 characters using only A-Z, 0-9 and '-'".to_owned()],
            )]),
        });
    }
    Ok((trimmed.to_owned(), normalized))
}

/// Validate a prefix or suffix segment (0..=16 chars from `A-Z`, `0-9`, `-`).
pub fn normalize_affix(raw: Option<&str>, field_name: &str) -> Result<String, GelyanError> {
    let trimmed = raw.map(str::trim).unwrap_or_default();
    let upper = trimmed.to_ascii_uppercase();
    if upper.len() > 16
        || !upper
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'-')
    {
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: format!(
                "{field_name} may contain at most 16 characters from A-Z, 0-9, and '-'"
            ),
            fields: BTreeMap::from([(
                field_name.to_owned(),
                vec!["must be at most 16 characters using only A-Z, 0-9 and '-'".to_owned()],
            )]),
        });
    }
    Ok(upper)
}

#[must_use]
pub const fn alphabet_for_format(format: CouponFormat) -> &'static [u8] {
    match format {
        CouponFormat::Alphanumeric => ALPHABET_ALPHANUM,
        CouponFormat::Letters => ALPHABET_LETTERS,
        CouponFormat::Digits => ALPHABET_DIGITS,
    }
}

/// Compute the final character length of a formatted generated code (prefix + body + dashes + suffix).
#[must_use]
pub fn formatted_code_length(
    body_len: usize,
    prefix: &str,
    suffix: &str,
    dash_every: Option<usize>,
) -> usize {
    let dashes = match dash_every {
        Some(n) if n > 0 && body_len > n => (body_len - 1) / n,
        _ => 0,
    };
    prefix.len() + body_len + dashes + suffix.len()
}

/// Validated batch generation parameters: `(quantity, code_length, prefix, suffix, dash_every, usage_limit)`.
pub type ValidatedGenerateCoupons = (i32, i32, String, String, Option<i32>, Option<i32>);

/// Validate batch generation parameters before persisting the batch & enqueuing the job.
pub fn validate_generate_coupons_input(
    input: &GenerateCouponsInput,
) -> Result<ValidatedGenerateCoupons, GelyanError> {
    let mut fields: BTreeMap<String, Vec<String>> = BTreeMap::new();

    if input.quantity < 1 || input.quantity > MAX_COUPON_BATCH_QTY {
        fields.insert(
            "quantity".to_owned(),
            vec![format!("must be between 1 and {MAX_COUPON_BATCH_QTY}")],
        );
    }

    let code_length = input.code_length.unwrap_or(DEFAULT_COUPON_CODE_LENGTH);
    if !(MIN_COUPON_LEN as i32..=MAX_COUPON_LEN as i32).contains(&code_length) {
        fields.insert(
            "code_length".to_owned(),
            vec![format!(
                "must be between {MIN_COUPON_LEN} and {MAX_COUPON_LEN}"
            )],
        );
    }

    if let Some(dash) = input.dash_every
        && !(1..=16).contains(&dash)
    {
        fields.insert(
            "dash_every".to_owned(),
            vec!["must be between 1 and 16".to_owned()],
        );
    }

    if let Some(limit) = input.usage_limit
        && limit <= 0
    {
        fields.insert(
            "usage_limit".to_owned(),
            vec!["must be strictly greater than 0".to_owned()],
        );
    }

    let prefix = match normalize_affix(input.prefix.as_deref(), "prefix") {
        Ok(v) => v,
        Err(GelyanError::Validation { fields: f, .. }) => {
            fields.extend(f);
            String::new()
        }
        Err(other) => return Err(other),
    };
    let suffix = match normalize_affix(input.suffix.as_deref(), "suffix") {
        Ok(v) => v,
        Err(GelyanError::Validation { fields: f, .. }) => {
            fields.extend(f);
            String::new()
        }
        Err(other) => return Err(other),
    };

    if fields.is_empty() {
        let total_len = formatted_code_length(
            code_length as usize,
            &prefix,
            &suffix,
            input.dash_every.map(|n| n as usize),
        );
        if !(MIN_COUPON_LEN..=MAX_COUPON_LEN).contains(&total_len) {
            // French: the Admin shows `code_length` messages to the merchant as is (CC-07).
            fields.insert(
                "code_length".to_owned(),
                vec![format!(
                    "Avec le préfixe, le suffixe et les tirets, un code ferait {total_len} caractères : il doit en compter entre {MIN_COUPON_LEN} et {MAX_COUPON_LEN}."
                )],
            );
        }

        // Guessing resistance (review CR-08): the keyspace must hold at least a million codes per
        // code issued, so one random guess hits a valid code with probability <= 1/1,000,000
        // (4 letters for 100,000 codes would let about one guess in three succeed).
        let base = alphabet_for_format(input.format).len() as u128;
        let capacity = base.saturating_pow(code_length as u32);
        if fields.is_empty()
            && (input.quantity as u128).saturating_mul(MIN_KEYSPACE_PER_CODE) > capacity
        {
            fields.insert(
                "code_length".to_owned(),
                vec![
                    "Codes trop courts pour cette quantité : ils seraient faciles à deviner. Allongez les codes ou choisissez le format lettres et chiffres."
                        .to_owned(),
                ],
            );
        }
    }

    if !fields.is_empty() {
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "invalid coupon generation parameters".to_owned(),
            fields,
        });
    }

    // Spec §2: generated codes default to 1 use per code if omitted.
    let effective_usage_limit = Some(input.usage_limit.unwrap_or(1));
    Ok((
        input.quantity,
        code_length,
        prefix,
        suffix,
        input.dash_every,
        effective_usage_limit,
    ))
}

/// Minimum keyspace per generated code (one random guess succeeds with probability <= 1e-6).
pub const MIN_KEYSPACE_PER_CODE: u128 = 1_000_000;

/// Number of distinct random parts for a format and length (shared by every batch of that shape).
#[must_use]
pub(crate) fn generation_capacity(format: CouponFormat, code_length: i32) -> u128 {
    let base = alphabet_for_format(format).len() as u128;
    base.saturating_pow(u32::try_from(code_length).unwrap_or(u32::MAX))
}

/// Generate a single coupon code using OS-backed CSPRNG (`OsRng`) with unbiased rejection sampling.
pub fn generate_single_code(
    body_len: usize,
    format: CouponFormat,
    prefix: &str,
    suffix: &str,
    dash_every: Option<usize>,
) -> Result<String, GelyanError> {
    let alphabet = alphabet_for_format(format);
    let alphabet_len = alphabet.len();
    let max_unbiased = (256 / alphabet_len) * alphabet_len;

    let mut body = Vec::with_capacity(body_len);
    let mut buf = [0_u8; 64];
    while body.len() < body_len {
        OsRng
            .try_fill_bytes(&mut buf)
            .map_err(|err| GelyanError::Internal {
                message: format!("OS CSPRNG unavailable for coupon generation: {err}"),
            })?;
        for &byte in &buf {
            if (byte as usize) < max_unbiased {
                body.push(alphabet[(byte as usize) % alphabet_len]);
                if body.len() == body_len {
                    break;
                }
            }
        }
    }

    let capacity = formatted_code_length(body_len, prefix, suffix, dash_every);
    let mut out = String::with_capacity(capacity);
    out.push_str(prefix);
    for (idx, &ch) in body.iter().enumerate() {
        if let Some(step) = dash_every
            && step > 0
            && idx > 0
            && idx % step == 0
        {
            out.push('-');
        }
        out.push(char::from(ch));
    }
    out.push_str(suffix);
    Ok(out)
}

/// Format coupon batch rows into a spreadsheet-safe `;`-delimited UTF-8 CSV (with BOM).
///
/// Every cell goes through [`crate::orders::sanitize_csv_cell`] (`=`, `+`, `-`, `@`, `\t`, `\r`).
#[must_use]
pub fn format_coupon_batch_csv(rows: &[(String, Option<i32>, i32, OffsetDateTime)]) -> String {
    let mut csv = String::from("\u{FEFF}");
    csv.push_str(&format_csv_row(&[
        "code",
        "usage_limit",
        "times_used",
        "created_at",
    ]));
    for (code, usage_limit, times_used, created_at) in rows {
        let limit_str = usage_limit.map_or_else(String::new, |v| v.to_string());
        let used_str = times_used.to_string();
        let created_str = created_at
            .format(&time::format_description::well_known::Rfc3339)
            .unwrap_or_else(|_| created_at.to_string());
        csv.push_str(&format_csv_row(&[
            code.as_str(),
            limit_str.as_str(),
            used_str.as_str(),
            created_str.as_str(),
        ]));
    }
    csv
}

/// Idempotent `async_jobs` handler for `promotions.generate_coupons`.
///
/// Replaying the job inspects how many codes already exist for `batch_id` and inserts ONLY the
/// missing remainder, retrying collisions in chunks until `requested_qty` is reached.
pub struct CouponBatchGenerateHandler {
    pub pool: PgPool,
}

#[async_trait]
impl AsyncJobHandler for CouponBatchGenerateHandler {
    async fn handle(&self, job: &ClaimedAsyncJob) -> Result<(), GelyanError> {
        let batch_id = job
            .payload
            .get("batch_id")
            .and_then(|v| v.as_str())
            .and_then(|s| Uuid::parse_str(s).ok())
            .ok_or_else(|| GelyanError::Internal {
                message: "promotions.generate_coupons payload missing valid batch_id".to_owned(),
            })?;

        run_coupon_batch_generation(&self.pool, batch_id).await
    }
}

type CouponBatchDbRow = (
    Uuid,
    Uuid,
    i32,
    i32,
    String,
    String,
    String,
    Option<i32>,
    Option<i32>,
    bool,
    String,
);

/// Execute (or resume idempotently) batch coupon generation for `batch_id`.
pub async fn run_coupon_batch_generation(pool: &PgPool, batch_id: Uuid) -> Result<(), GelyanError> {
    let batch: Option<CouponBatchDbRow> = sqlx::query_as(
        r#"
        SELECT rule_id, channel_id, requested_qty, code_length, format,
               prefix, suffix, dash_every, usage_limit, may_launch, status
        FROM sales_rule_coupon_batches
        WHERE id = $1
        "#,
    )
    .bind(batch_id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;

    let Some((
        rule_id,
        channel_id,
        requested_qty,
        code_length,
        format_raw,
        prefix,
        suffix,
        dash_every,
        usage_limit,
        may_launch,
        status,
    )) = batch
    else {
        // Parent rule or batch was deleted before worker ran: no-op.
        return Ok(());
    };

    if status == "completed" {
        return Ok(());
    }

    let format = CouponFormat::parse(&format_raw)?;

    sqlx::query(
        "UPDATE sales_rule_coupon_batches SET status = 'running', error_message = NULL WHERE id = $1",
    )
    .bind(batch_id)
    .execute(pool)
    .await
    .map_err(db_err)?;

    // Idempotency and overlap safety (review CR-13): every chunk runs in its own transaction that
    // locks the batch row and re-counts the codes already inserted. A replayed job, or a second
    // worker that re-claimed the job after its visibility timeout, therefore only tops up the
    // remainder and can never exceed the requested quantity.
    let mut inserted_total: i32;
    let mut consecutive_empty_rounds = 0_u32;
    loop {
        let mut tx = pool.begin().await.map_err(db_err)?;
        crate::offers::guard_rule_tx(&mut tx, rule_id).await?;
        let batch_still_exists: Option<Uuid> =
            sqlx::query_scalar("SELECT id FROM sales_rule_coupon_batches WHERE id = $1 FOR UPDATE")
                .bind(batch_id)
                .fetch_optional(&mut *tx)
                .await
                .map_err(db_err)?;
        if batch_still_exists.is_none() {
            // The rule changed mode or was deleted meanwhile: nothing left to generate (CC-11).
            return Ok(());
        }
        let existing_count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM sales_rule_coupons WHERE batch_id = $1")
                .bind(batch_id)
                .fetch_one(&mut *tx)
                .await
                .map_err(db_err)?;
        inserted_total = i32::try_from(existing_count).unwrap_or(requested_qty);
        if inserted_total >= requested_qty {
            tx.commit().await.map_err(db_err)?;
            break;
        }

        // The codes may start a campaign that was in force when they were queued: the batch then
        // stops here, and no retry can change that (review P14I-095).
        if let Some(refusal) =
            super::service::queued_codes_refusal_tx(&mut tx, rule_id, may_launch).await?
        {
            drop(tx);
            mark_batch_failed(pool, batch_id, &refusal).await;
            return Ok(());
        }

        let remaining = (requested_qty - inserted_total) as usize;
        let chunk_target = remaining.min(INSERT_CHUNK_SIZE);

        // Generate a deduplicated chunk of candidates using OsRng.
        let mut candidates: Vec<String> = Vec::with_capacity(chunk_target);
        let mut seen = std::collections::HashSet::with_capacity(chunk_target);
        let mut local_attempts = 0_usize;
        let max_local_attempts = chunk_target.saturating_mul(10).max(100);
        while candidates.len() < chunk_target && local_attempts < max_local_attempts {
            local_attempts += 1;
            let code = generate_single_code(
                code_length as usize,
                format,
                &prefix,
                &suffix,
                dash_every.map(|v| v as usize),
            )?;
            if seen.insert(code.clone()) {
                candidates.push(code);
            }
        }

        if candidates.is_empty() {
            drop(tx);
            mark_batch_failed(pool, batch_id, "Plus assez de codes disponibles pour ce format. Allongez les codes ou changez de préfixe.").await;
            return Err(GelyanError::Internal {
                message: "coupon batch exhausted code space".to_owned(),
            });
        }

        let mut qb: QueryBuilder<Postgres> = QueryBuilder::new(
            "INSERT INTO sales_rule_coupons (rule_id, channel_id, code, code_normalized, usage_limit, batch_id) ",
        );
        qb.push_values(&candidates, |mut b, code| {
            b.push_bind(rule_id)
                .push_bind(channel_id)
                .push_bind(code)
                .push_bind(code)
                .push_bind(usage_limit)
                .push_bind(batch_id);
        });
        qb.push(" ON CONFLICT (channel_id, code_normalized) DO NOTHING");

        let res = qb.build().execute(&mut *tx).await.map_err(db_err)?;
        let newly_inserted = i32::try_from(res.rows_affected()).unwrap_or(0);
        inserted_total = inserted_total.saturating_add(newly_inserted);

        sqlx::query("UPDATE sales_rule_coupon_batches SET generated_qty = $2 WHERE id = $1")
            .bind(batch_id)
            .bind(inserted_total.min(requested_qty))
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
        tx.commit().await.map_err(db_err)?;

        if newly_inserted == 0 {
            consecutive_empty_rounds += 1;
            if consecutive_empty_rounds >= 10 {
                mark_batch_failed(
                    pool,
                    batch_id,
                    "Impossible de trouver des codes encore libres. Allongez les codes ou changez de préfixe.",
                )
                .await;
                return Err(GelyanError::Internal {
                    message: "coupon batch exceeded collision retry budget".to_owned(),
                });
            }
        } else {
            consecutive_empty_rounds = 0;
        }
    }

    sqlx::query(
        r#"
        UPDATE sales_rule_coupon_batches
        SET status = 'completed',
            generated_qty = $2,
            error_message = NULL,
            completed_at = COALESCE(completed_at, now())
        WHERE id = $1
        "#,
    )
    .bind(batch_id)
    .bind(inserted_total.min(requested_qty))
    .execute(pool)
    .await
    .map_err(db_err)?;

    Ok(())
}

async fn mark_batch_failed(pool: &PgPool, batch_id: Uuid, message: &str) {
    let _ = sqlx::query(
        "UPDATE sales_rule_coupon_batches SET status = 'failed', error_message = $2 WHERE id = $1",
    )
    .bind(batch_id)
    .bind(message)
    .execute(pool)
    .await;
}

fn db_err(err: sqlx::Error) -> GelyanError {
    GelyanError::Internal {
        message: format!("promotions coupon database error: {err}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::datetime;

    #[test]
    fn generation_rejects_a_guessable_keyspace() {
        // Review CR-08: 100,000 codes of 4 letters (23^4 = 279,841) would let one random guess
        // in three succeed; 4 digits for 2,000 codes about one in two.
        let input = |quantity, code_length, format| GenerateCouponsInput {
            quantity,
            code_length: Some(code_length),
            format,
            prefix: None,
            suffix: None,
            dash_every: None,
            usage_limit: None,
            publication_token: None,
        };
        for (quantity, len, format) in [
            (100_000, 4, CouponFormat::Letters),
            (2_000, 4, CouponFormat::Digits),
            (100_000, 12, CouponFormat::Digits),
        ] {
            let err = validate_generate_coupons_input(&input(quantity, len, format)).unwrap_err();
            assert!(
                matches!(&err, GelyanError::Validation { fields, .. } if fields.contains_key("code_length")),
                "{quantity} × {len} {format:?}: {err:?}"
            );
        }
        // Defaults stay valid: 100,000 alphanumeric codes of 12 characters.
        validate_generate_coupons_input(&input(100_000, 12, CouponFormat::Alphanumeric)).unwrap();
        validate_generate_coupons_input(&input(100_000, 13, CouponFormat::Digits)).unwrap();
    }

    #[test]
    fn normalizes_and_validates_codes() {
        let (raw, norm) = normalize_coupon_code("  bienvenue-10 ").unwrap();
        assert_eq!(raw, "bienvenue-10");
        assert_eq!(norm, "BIENVENUE-10");

        assert!(normalize_coupon_code("ABC").is_err()); // too short (<4)
        assert!(normalize_coupon_code(&"A".repeat(33)).is_err()); // too long (>32)
        assert!(normalize_coupon_code("CODE 123").is_err()); // internal space
        assert!(normalize_coupon_code("ÉTÉ2026").is_err()); // non-ASCII
        assert!(normalize_coupon_code("CODE_123").is_err()); // underscore
    }

    #[test]
    fn generated_codes_use_unambiguous_alphabet_and_dashes() {
        for fmt in [
            CouponFormat::Alphanumeric,
            CouponFormat::Letters,
            CouponFormat::Digits,
        ] {
            for _ in 0..200 {
                let code = generate_single_code(12, fmt, "VIP-", "", Some(4)).unwrap();
                assert_eq!(code.len(), 4 + 12 + 2);
                assert!(code.starts_with("VIP-"));
                let body = &code[4..];
                let parts: Vec<&str> = body.split('-').collect();
                assert_eq!(parts.len(), 3);
                for part in parts {
                    assert_eq!(part.len(), 4);
                    for b in part.bytes() {
                        assert!(!matches!(b, b'0' | b'O' | b'1' | b'I' | b'L'));
                        assert!(alphabet_for_format(fmt).contains(&b));
                    }
                }
            }
        }
    }

    #[test]
    fn csv_export_escapes_formula_prefixes() {
        let ts = datetime!(2026-12-15 10:00:00 UTC);
        let csv = format_coupon_batch_csv(&[
            ("-MINUS123".to_owned(), Some(1), 0, ts),
            ("=HYPERLINK".to_owned(), None, 0, ts),
            ("+PLUS123".to_owned(), Some(5), 2, ts),
            ("@AT12345".to_owned(), Some(1), 0, ts),
            ("\tTAB123".to_owned(), Some(1), 0, ts),
            ("\rCR1234".to_owned(), Some(1), 0, ts),
            ("SAFE2026".to_owned(), Some(1), 0, ts),
        ]);
        assert!(csv.contains("'-MINUS123;1;0;"));
        assert!(csv.contains("'=HYPERLINK;;0;"));
        assert!(csv.contains("'+PLUS123;5;2;"));
        assert!(csv.contains("'@AT12345;1;0;"));
        assert!(csv.contains("'\tTAB123;1;0;"));
        assert!(csv.contains("\"'\rCR1234\";1;0;"));
        assert!(csv.contains("SAFE2026;1;0;"));
    }
}
