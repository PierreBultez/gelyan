-- Gelyan P0 Review Hardening (Lot A) — Async Worker Reclaim Index
--
-- Scope: a single index, no new table (docs/04-data-model.md §8, "P0 review" row).
-- `claim_next_job` (crates/gelyan-core/src/worker.rs) also reclaims jobs left in `processing`
-- past the visibility timeout. `idx_async_jobs_poll` only covers `status = 'pending'`, so that
-- branch scanned every job of the queue. This partial index serves it, letting the planner
-- combine both partial indexes for the `pending OR stale processing` claim predicate.

CREATE INDEX idx_async_jobs_processing_lease
    ON async_jobs (queue, locked_at)
    WHERE status = 'processing';
