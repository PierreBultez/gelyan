//! Dedicated projection task (`cart-announced-reductions.md` decision 26).
//!
//! Runs apart from mail, payments, expirations and imports, with its own connections: a long
//! catalogue change never delays them, and they never delay it.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use sqlx::PgPool;
use sqlx::postgres::PgListener;
use tokio::sync::watch;
use uuid::Uuid;

use super::{OfferEngine, db_err, next_boundary, pending_channels, projection_lag};
use gelyan_types::GelyanError;

/// `NOTIFY` channel written by the change stream. Only a wake-up: missing one costs a poll interval.
const WAKE_CHANNEL: &str = "gelyan_cart_offers";
/// Longest sleep between two looks at the change stream.
const POLL_INTERVAL: Duration = Duration::from_secs(5);
const LAG_CHECK_INTERVAL: Duration = Duration::from_secs(15);
/// Backlog after which announced prices are paused and somebody must look.
const LAG_ALERT_SECONDS: i64 = 60;
/// Longest share of a pass one channel gets before the next channel's turn (review P14I-032).
const CHANNEL_SLICE: Duration = Duration::from_secs(2);
const FIRST_RETRY: Duration = Duration::from_millis(100);
const LAST_RETRY: Duration = Duration::from_secs(30);

/// A channel whose last pass failed or was overtaken by new changes.
struct Retry {
    attempts: u32,
    not_before: Instant,
}

/// Keeps the reference prices of every channel up to date.
pub struct ProjectionWorker {
    pool: PgPool,
    engine: OfferEngine,
}

impl std::fmt::Debug for ProjectionWorker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProjectionWorker")
            .field("engine", &self.engine)
            .finish_non_exhaustive()
    }
}

impl ProjectionWorker {
    /// `pool` must be reserved to this task: one connection listens, another one works.
    #[must_use]
    pub const fn new(pool: PgPool, engine: OfferEngine) -> Self {
        Self { pool, engine }
    }

    /// Run until `shutdown` becomes `true`. The batch in progress is finished first.
    pub async fn run(self, mut shutdown: watch::Receiver<bool>) {
        tracing::info!("price history projector started");
        // The lag is watched on its own clock, whatever a pass is doing (review P14I-032).
        let monitor = {
            let pool = self.pool.clone();
            let mut stop = shutdown.clone();
            tokio::spawn(async move {
                let mut every = tokio::time::interval(LAG_CHECK_INTERVAL);
                loop {
                    let stopping = tokio::select! {
                        _ = stop.wait_for(|stop| *stop) => true,
                        _ = every.tick() => false,
                    };
                    if stopping {
                        break;
                    }
                    report_lag(&pool).await;
                }
            })
        };
        self.record_defaults(&mut shutdown).await;
        let mut listener = None;
        let mut retries: BTreeMap<Uuid, Retry> = BTreeMap::new();
        while !*shutdown.borrow() {
            if listener.is_none() {
                listener = match self.listen().await {
                    Ok(fresh) => Some(fresh),
                    Err(err) => {
                        tracing::warn!(error = %err, "price history notifications unavailable, polling");
                        None
                    }
                };
            }
            let more = match self.pass(&mut retries, &shutdown).await {
                Ok(more) => more,
                Err(err) => {
                    tracing::error!(error = %err, "price history pass failed");
                    false
                }
            };
            // A channel stopped at its slice goes on at once, after the others had their turn.
            let pause = if more {
                Duration::ZERO
            } else {
                self.pause(&retries).await
            };
            tokio::select! {
                _ = shutdown.wait_for(|stop| *stop) => break,
                () = tokio::time::sleep(pause) => {}
                woken = wait_for_change(&mut listener) => {
                    if let Err(err) = woken {
                        tracing::warn!(error = %err, "price history notifications lost, reconnecting");
                        listener = None;
                    }
                }
            }
        }
        if let Err(err) = monitor.await {
            tracing::warn!(error = %err, "price history lag monitor ended abnormally");
        }
        tracing::info!("price history projector stopped");
    }

    /// Every evaluation uses the startup defaults of the process: no pass starts before they are
    /// recorded, however long that takes (review P14I-055).
    async fn record_defaults(&self, shutdown: &mut watch::Receiver<bool>) {
        let mut delay = FIRST_RETRY;
        while let Err(err) = self.engine.require_defaults(&self.pool).await {
            tracing::error!(
                error = %err,
                retry_ms = millis(delay),
                "price history: startup defaults not recorded, nothing is projected"
            );
            tokio::select! {
                _ = shutdown.wait_for(|stop| *stop) => return,
                () = tokio::time::sleep(delay) => {}
            }
            delay = (delay * 2).min(LAST_RETRY);
        }
    }

    async fn listen(&self) -> Result<PgListener, GelyanError> {
        let mut listener = PgListener::connect_with(&self.pool).await.map_err(db_err)?;
        listener.listen(WAKE_CHANNEL).await.map_err(db_err)?;
        Ok(listener)
    }

    /// One look at every channel with work, each for at most [`CHANNEL_SLICE`]. A failing or long
    /// channel never holds back the others, and a shutdown is seen between two channels. Returns
    /// whether a channel stopped at its slice with work left.
    async fn pass(
        &self,
        retries: &mut BTreeMap<Uuid, Retry>,
        shutdown: &watch::Receiver<bool>,
    ) -> Result<bool, GelyanError> {
        let pending = pending_channels(&self.pool).await?;
        retries.retain(|channel, _| pending.contains(channel));
        let mut more = false;
        for channel_id in pending {
            if *shutdown.borrow() {
                break;
            }
            if retries
                .get(&channel_id)
                .is_some_and(|retry| retry.not_before > Instant::now())
            {
                continue;
            }
            let started = Instant::now();
            match self
                .engine
                .project_channel_until(&self.pool, channel_id, Some(started + CHANNEL_SLICE))
                .await
            {
                Ok(report) => {
                    let duration = started.elapsed();
                    tracing::info!(
                        %channel_id,
                        products = report.products,
                        published_keys = report.published_keys,
                        stale_keys = report.stale_keys,
                        batches = report.batches,
                        complete = report.complete,
                        retries = retries.get(&channel_id).map_or(0, |retry| retry.attempts),
                        duration_ms = millis(duration),
                        slowest_batch_ms = millis(report.slowest_batch),
                        guard_wait_ms = millis(report.guard_wait),
                        longest_guard_hold_ms = millis(report.longest_guard_hold),
                        yielded = report.yielded,
                        "price history projected"
                    );
                    if report.yielded {
                        more = true;
                    } else if report.complete {
                        retries.remove(&channel_id);
                    } else {
                        schedule_retry(retries, channel_id);
                    }
                }
                Err(err) => {
                    tracing::error!(%channel_id, error = %err, "price history projection failed");
                    schedule_retry(retries, channel_id);
                }
            }
            tokio::task::yield_now().await;
        }
        Ok(more)
    }

    async fn pause(&self, retries: &BTreeMap<Uuid, Retry>) -> Duration {
        let now = Instant::now();
        let retry = retries
            .values()
            .map(|retry| retry.not_before.saturating_duration_since(now))
            .min();
        let due = match next_boundary(&self.pool).await {
            Ok(due) => due,
            Err(err) => {
                tracing::warn!(error = %err, "next price history instant unavailable");
                None
            }
        };
        retry
            .into_iter()
            .chain(due)
            .chain([POLL_INTERVAL])
            .min()
            .unwrap_or(POLL_INTERVAL)
    }
}

/// Log the lag of every channel: an error once somebody must look.
async fn report_lag(pool: &PgPool) {
    let lags = match projection_lag(pool).await {
        Ok(lags) => lags,
        Err(err) => {
            tracing::error!(error = %err, "price history lag unavailable");
            return;
        }
    };
    for lag in lags {
        if lag.needs_attention() {
            tracing::error!(
                channel_id = %lag.channel_id,
                health = %lag.health,
                pending_revisions = lag.pending_revisions,
                oldest_pending_seconds = lag.oldest_pending_seconds,
                overdue_boundaries = lag.overdue_boundaries,
                blocked_keys = lag.blocked_keys,
                "price history late or broken: announced reductions are paused"
            );
        } else if lag.pending_revisions > 0 {
            tracing::info!(
                channel_id = %lag.channel_id,
                pending_revisions = lag.pending_revisions,
                oldest_pending_seconds = lag.oldest_pending_seconds,
                "price history lag"
            );
        }
    }
}

impl super::ProjectionLag {
    /// Over a minute late, or stopped on a contradiction.
    #[must_use]
    pub fn needs_attention(&self) -> bool {
        self.health == "blocked"
            || self.blocked_keys > 0
            || self.oldest_pending_seconds > LAG_ALERT_SECONDS
    }
}

fn schedule_retry(retries: &mut BTreeMap<Uuid, Retry>, channel_id: Uuid) {
    let attempts = retries
        .get(&channel_id)
        .map_or(0, |retry| retry.attempts)
        .saturating_add(1);
    let delay = FIRST_RETRY
        .saturating_mul(1 << attempts.min(12).saturating_sub(1))
        .min(LAST_RETRY);
    retries.insert(
        channel_id,
        Retry {
            attempts,
            not_before: Instant::now() + delay,
        },
    );
}

fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

/// Never returns without a listener: the poll interval ends the wait.
async fn wait_for_change(listener: &mut Option<PgListener>) -> Result<(), GelyanError> {
    match listener {
        Some(listener) => listener.recv().await.map(|_| ()).map_err(db_err),
        None => std::future::pending().await,
    }
}
