//! Delayed retries without lockout (CNIL deliberation 2022-100 §43) and silent request quotas.
//!
//! One row of `customer_login_throttles` per keyed subject ([`ThrottleSubject`]). Rows exist for
//! addresses with and without an account, so the behaviour never reveals which is which. The
//! same table holds the hourly quotas of reset and tracking-link requests under other subject
//! scopes (`failures` is then the request count of the current window).

use sqlx::PgPool;
use time::{Duration, OffsetDateTime};

use super::{AccountError, ThrottleSubject};

/// Consecutive failures allowed before each further attempt is delayed.
pub const FAILURES_BEFORE_DELAY: i32 = 5;
/// First delay, doubled at each further failure. Strictly above one minute, the example
/// threshold of CNIL 2022-100 §43 (acceptance A2).
pub const FIRST_DELAY: Duration = Duration::minutes(2);
/// Longest delay.
pub const MAX_DELAY: Duration = Duration::hours(1);
/// Failed attempts allowed in one window.
pub const MAX_FAILURES_PER_WINDOW: i32 = 25;
/// Counting window of the cap.
pub const WINDOW: Duration = Duration::hours(24);
/// Rows untouched for this long are purged by housekeeping (`worker::purge_housekeeping`).
pub const IDLE_PURGE_AFTER: Duration = Duration::hours(24);

/// Persisted state of one subject.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThrottleState {
    pub failures: i32,
    pub window_started_at: OffsetDateTime,
    pub blocked_until: Option<OffsetDateTime>,
}

/// Delay of the attempt following `failures` consecutive failures, if any.
#[must_use]
pub fn delay_after(failures: i32) -> Option<Duration> {
    if failures < FAILURES_BEFORE_DELAY {
        return None;
    }
    let doublings = u32::try_from(failures - FAILURES_BEFORE_DELAY).unwrap_or(u32::MAX);
    let secs = FIRST_DELAY
        .whole_seconds()
        .checked_shl(doublings.min(32))
        .unwrap_or(i64::MAX)
        .min(MAX_DELAY.whole_seconds());
    Some(Duration::seconds(secs))
}

fn whole_secs_until(until: OffsetDateTime, now: OffsetDateTime) -> u64 {
    let d = until - now;
    let secs = d.whole_seconds() + i64::from(d.subsec_nanoseconds() > 0);
    u64::try_from(secs.max(1)).unwrap_or(1)
}

/// Seconds to wait before the next attempt, or `None` when an attempt is allowed now.
#[must_use]
pub fn retry_after(state: &ThrottleState, now: OffsetDateTime) -> Option<u64> {
    let window_end = state.window_started_at + WINDOW;
    if now >= window_end {
        return None;
    }
    if state.failures >= MAX_FAILURES_PER_WINDOW {
        return Some(whole_secs_until(window_end, now));
    }
    state
        .blocked_until
        .filter(|until| *until > now)
        .map(|until| whole_secs_until(until, now))
}

/// State after one more failure at `now`.
#[must_use]
pub fn after_failure(state: Option<ThrottleState>, now: OffsetDateTime) -> ThrottleState {
    let (failures, window_started_at) = match state {
        Some(s) if now < s.window_started_at + WINDOW => (s.failures, s.window_started_at),
        _ => (0, now),
    };
    let failures = failures.saturating_add(1);
    let blocked_until = if failures >= MAX_FAILURES_PER_WINDOW {
        Some(window_started_at + WINDOW)
    } else {
        delay_after(failures).map(|d| now + d)
    };
    ThrottleState {
        failures,
        window_started_at,
        blocked_until,
    }
}

async fn load(
    db: impl sqlx::PgExecutor<'_>,
    subject: &ThrottleSubject,
    lock: bool,
) -> Result<Option<ThrottleState>, AccountError> {
    let sql = if lock {
        "SELECT failures, window_started_at, blocked_until FROM customer_login_throttles
          WHERE subject_key = $1 FOR UPDATE"
    } else {
        "SELECT failures, window_started_at, blocked_until FROM customer_login_throttles
          WHERE subject_key = $1"
    };
    let row: Option<(i32, OffsetDateTime, Option<OffsetDateTime>)> = sqlx::query_as(sql)
        .bind(subject.as_bytes())
        .fetch_optional(db)
        .await?;
    Ok(row.map(
        |(failures, window_started_at, blocked_until)| ThrottleState {
            failures,
            window_started_at,
            blocked_until,
        },
    ))
}

/// Seconds the subject must still wait, if blocked.
pub async fn check(
    pool: &PgPool,
    subject: &ThrottleSubject,
    now: OffsetDateTime,
) -> Result<Option<u64>, AccountError> {
    Ok(load(pool, subject, false)
        .await?
        .and_then(|s| retry_after(&s, now)))
}

/// Record one failed attempt atomically (concurrent failures are serialised on the row).
pub async fn record_failure(
    pool: &PgPool,
    subject: &ThrottleSubject,
    now: OffsetDateTime,
) -> Result<ThrottleState, AccountError> {
    let mut tx = pool.begin().await?;
    sqlx::query(
        "INSERT INTO customer_login_throttles (subject_key, failures, window_started_at, updated_at)
         VALUES ($1, 0, $2, $2) ON CONFLICT (subject_key) DO NOTHING",
    )
    .bind(subject.as_bytes())
    .bind(now)
    .execute(&mut *tx)
    .await?;
    let current = load(&mut *tx, subject, true).await?;
    let current = current.filter(|s| s.failures > 0);
    let next = after_failure(current, now);
    sqlx::query(
        "UPDATE customer_login_throttles
            SET failures = $2, window_started_at = $3, blocked_until = $4, updated_at = $5
          WHERE subject_key = $1",
    )
    .bind(subject.as_bytes())
    .bind(next.failures)
    .bind(next.window_started_at)
    .bind(next.blocked_until)
    .bind(now)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(next)
}

/// Reserve one password attempt atomically: refuse it while the subject is blocked, otherwise
/// count it as a failure **before** the password is checked, so concurrent attempts are
/// serialised on the row and each one is counted (a success then calls [`clear`]).
pub async fn reserve(
    pool: &PgPool,
    subject: &ThrottleSubject,
    now: OffsetDateTime,
) -> Result<Option<u64>, AccountError> {
    let mut tx = pool.begin().await?;
    sqlx::query(
        "INSERT INTO customer_login_throttles (subject_key, failures, window_started_at, updated_at)
         VALUES ($1, 0, $2, $2) ON CONFLICT (subject_key) DO NOTHING",
    )
    .bind(subject.as_bytes())
    .bind(now)
    .execute(&mut *tx)
    .await?;
    let current = load(&mut *tx, subject, true).await?;
    if let Some(wait) = current.as_ref().and_then(|s| retry_after(s, now)) {
        tx.rollback().await?;
        return Ok(Some(wait));
    }
    let next = after_failure(current.filter(|s| s.failures > 0), now);
    sqlx::query(
        "UPDATE customer_login_throttles
            SET failures = $2, window_started_at = $3, blocked_until = $4, updated_at = $5
          WHERE subject_key = $1",
    )
    .bind(subject.as_bytes())
    .bind(next.failures)
    .bind(next.window_started_at)
    .bind(next.blocked_until)
    .bind(now)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(None)
}

/// A successful sign-in resets the account counter.
pub async fn clear(pool: &PgPool, subject: &ThrottleSubject) -> Result<(), AccountError> {
    sqlx::query("DELETE FROM customer_login_throttles WHERE subject_key = $1")
        .bind(subject.as_bytes())
        .execute(pool)
        .await?;
    Ok(())
}

/// Consume one unit of an hourly-style quota. Returns `false` when the quota is spent: the
/// caller then does nothing and still answers with its generic response.
pub async fn consume_quota(
    pool: &PgPool,
    subject: &ThrottleSubject,
    limit: i32,
    window: Duration,
    now: OffsetDateTime,
) -> Result<bool, AccountError> {
    let mut tx = pool.begin().await?;
    sqlx::query(
        "INSERT INTO customer_login_throttles (subject_key, failures, window_started_at, updated_at)
         VALUES ($1, 0, $2, $2) ON CONFLICT (subject_key) DO NOTHING",
    )
    .bind(subject.as_bytes())
    .bind(now)
    .execute(&mut *tx)
    .await?;
    let state = load(&mut *tx, subject, true).await?;
    let (count, started) = match state {
        Some(s) if now < s.window_started_at + window => (s.failures, s.window_started_at),
        _ => (0, now),
    };
    let allowed = count < limit;
    sqlx::query(
        "UPDATE customer_login_throttles
            SET failures = $2, window_started_at = $3, updated_at = $4 WHERE subject_key = $1",
    )
    .bind(subject.as_bytes())
    .bind(if allowed { count + 1 } else { count })
    .bind(started)
    .bind(now)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(allowed)
}

/// Atomically check and reserve one failure slot across a pair of fixed-window throttle subjects
/// (e.g. cart limit `10/h` and IP limit `30/h` for storefront coupon validation), locking both
/// rows in deterministic ascending byte order so concurrent probes cannot race or deadlock.
///
/// Returns `Ok(Ok(reservation))` when allowed (both counters incremented by 1), or
/// `Ok(Err(retry_after_secs))` when either subject already reached its limit (zero counters
/// incremented). Pass the reservation to [`release_fixed_window_pair`] when the attempt succeeds so
/// only failed codes remain counted.
pub async fn reserve_fixed_window_pair(
    pool: &PgPool,
    first: (&ThrottleSubject, i32),
    second: (&ThrottleSubject, i32),
    window: Duration,
    now: OffsetDateTime,
) -> Result<Result<PairReservation, u64>, AccountError> {
    let mut pair = [first, second];
    pair.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));

    let mut tx = pool.begin().await?;
    for (subject, _) in pair {
        sqlx::query(
            "INSERT INTO customer_login_throttles (subject_key, failures, window_started_at, updated_at)
             VALUES ($1, 0, $2, $2) ON CONFLICT (subject_key) DO NOTHING",
        )
        .bind(subject.as_bytes())
        .bind(now)
        .execute(&mut *tx)
        .await?;
    }

    let mut states = Vec::with_capacity(2);
    let mut max_wait: Option<u64> = None;
    for (subject, limit) in pair {
        let state = load(&mut *tx, subject, true).await?;
        let (count, started) = match state {
            Some(s) if now < s.window_started_at + window => (s.failures, s.window_started_at),
            _ => (0, now),
        };
        if count >= limit {
            let wait = whole_secs_until(started + window, now);
            max_wait = Some(max_wait.map_or(wait, |prev| prev.max(wait)));
        }
        states.push((subject, count, started));
    }

    if let Some(wait) = max_wait {
        tx.rollback().await?;
        return Ok(Err(wait));
    }

    let reservation = PairReservation {
        windows: states
            .iter()
            .map(|(subject, _, started)| (subject.as_bytes().to_vec(), *started))
            .collect(),
    };
    for (subject, count, started) in states {
        sqlx::query(
            "UPDATE customer_login_throttles
                SET failures = $2, window_started_at = $3, updated_at = $4
              WHERE subject_key = $1",
        )
        .bind(subject.as_bytes())
        .bind(count.saturating_add(1))
        .bind(started)
        .bind(now)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(Ok(reservation))
}

/// The windows a [`reserve_fixed_window_pair`] call counted its attempt in, in lock order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairReservation {
    windows: Vec<(Vec<u8>, OffsetDateTime)>,
}

/// Release one reserved slot from a pair of fixed-window throttle subjects after an attempt
/// succeeds (e.g. a valid coupon code), locking in ascending byte order. Each slot is only given
/// back to the window it was taken from: once a subject's window has moved on, its new count is
/// left alone (review P14E-016), and `updated_at` never goes backwards.
pub async fn release_fixed_window_pair(
    pool: &PgPool,
    reservation: &PairReservation,
    now: OffsetDateTime,
) -> Result<(), AccountError> {
    let mut tx = pool.begin().await?;
    for (subject_key, window_started_at) in &reservation.windows {
        sqlx::query(
            "UPDATE customer_login_throttles
                SET failures = GREATEST(failures - 1, 0), updated_at = GREATEST(updated_at, $3)
              WHERE subject_key = $1 AND window_started_at = $2",
        )
        .bind(subject_key.as_slice())
        .bind(window_started_at)
        .bind(now)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

/// Every per-address subject scope (login delays and the silent request quotas).
pub const ADDRESS_SCOPES: [&str; 4] = ["login", "reset", "account_exists", "tracking-link"];

/// Throttle subjects of the customer accounts included in a privacy request, computed BEFORE
/// the erasure scrubs their addresses (the key is not in the database).
pub async fn subjects_of_privacy_request(
    privacy_pool: &PgPool,
    app_pool: &PgPool,
    key: &super::ThrottleKey,
    request_id: uuid::Uuid,
) -> Result<Vec<ThrottleSubject>, AccountError> {
    // The privacy login reads the decisions; the application login reads the addresses.
    let ids: Vec<uuid::Uuid> = sqlx::query_scalar(
        "SELECT record_id FROM privacy_request_records
          WHERE request_id = $1 AND record_type = 'customer' AND decision = 'included'",
    )
    .bind(request_id)
    .fetch_all(privacy_pool)
    .await?;
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let accounts: Vec<(uuid::Uuid, String)> = sqlx::query_as(
        "SELECT channel_id, email FROM customers WHERE id = ANY($1) AND anonymized_at IS NULL",
    )
    .bind(&ids)
    .fetch_all(app_pool)
    .await?;
    Ok(accounts
        .iter()
        .flat_map(|(channel, email)| {
            ADDRESS_SCOPES
                .iter()
                .map(move |scope| key.subject(scope, *channel, email))
        })
        .collect())
}

/// Delete throttle rows (account erasure).
pub async fn forget(pool: &PgPool, subjects: &[ThrottleSubject]) -> Result<u64, AccountError> {
    if subjects.is_empty() {
        return Ok(0);
    }
    let keys: Vec<Vec<u8>> = subjects.iter().map(|s| s.as_bytes().to_vec()).collect();
    let done = sqlx::query("DELETE FROM customer_login_throttles WHERE subject_key = ANY($1)")
        .bind(keys)
        .execute(pool)
        .await?;
    Ok(done.rows_affected())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delays_double_from_two_minutes_to_one_hour() {
        assert_eq!(delay_after(4), None);
        assert!(delay_after(5).is_some_and(|d| d > Duration::minutes(1)));
        assert_eq!(delay_after(5), Some(Duration::minutes(2)));
        assert_eq!(delay_after(6), Some(Duration::minutes(4)));
        assert_eq!(delay_after(9), Some(Duration::minutes(32)));
        assert_eq!(delay_after(10), Some(Duration::hours(1)));
        assert_eq!(delay_after(24), Some(Duration::hours(1)));
        assert_eq!(delay_after(i32::MAX), Some(Duration::hours(1)));
    }

    #[test]
    fn cap_blocks_until_the_window_ends() {
        let t0 = time::macros::datetime!(2026-12-01 00:00 UTC);
        let mut state = None;
        let mut now = t0;
        for _ in 0..MAX_FAILURES_PER_WINDOW {
            let s = after_failure(state, now);
            now = s.blocked_until.unwrap_or(now) + Duration::seconds(1);
            state = Some(s);
        }
        let s = state.unwrap_or_else(|| unreachable!());
        assert_eq!(s.failures, 25);
        // Delays of 2+4+…+32 minutes then 1 h add up to about 16 h: the 25th failure falls inside
        // the 24 h window, and the cap then blocks until the window ends.
        assert!(now > t0 + Duration::hours(15));
        assert_eq!(s.blocked_until, Some(t0 + WINDOW));
        assert!(retry_after(&s, t0 + Duration::hours(20)).is_some());
        assert_eq!(retry_after(&s, t0 + WINDOW), None);
        // A new window starts from scratch.
        assert_eq!(after_failure(Some(s), t0 + WINDOW).failures, 1);
    }
}
