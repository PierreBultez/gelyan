-- Gelyan P0 Review Hardening (Lot B) — Security Defaults
--
-- Scope (docs/04-data-model.md §8, "P0 review (Lot B)" row):
--   - m1: revoke EXECUTE on SECURITY DEFINER `purge_expired_webhook_events(INTEGER)` from PUBLIC
--         (matches `redact_order_history_comments` in Migration 1; `gelyan_app` keeps explicit GRANT).
--   - S7: add `admin_login_lockouts` keyed by `(admin_user_id, client_ip)` CIDR (`/32` for IPv4,
--         `/64` for IPv6) so failed logins from an attacker IP can never lock out the legitimate
--         admin from their own IP (eliminates targeted account-lockout DoS).
--
-- Zero P1 accounting/withdrawal tables (`invoices`, `credit_memos`, `shipments`, `withdrawal_requests`).

-- ============================================================================
-- m1 — Restrict SECURITY DEFINER webhook purge function away from PUBLIC
-- ============================================================================

REVOKE EXECUTE ON FUNCTION purge_expired_webhook_events(INTEGER) FROM PUBLIC;

-- ============================================================================
-- S7 — Per-(admin_user, client_ip) brute-force login lockout table
-- ============================================================================

CREATE TABLE admin_login_lockouts (
    admin_user_id         UUID NOT NULL REFERENCES admin_users(id) ON DELETE CASCADE,
    client_ip             CIDR NOT NULL,
    failed_login_attempts INT NOT NULL DEFAULT 0 CHECK (failed_login_attempts >= 0),
    locked_until          TIMESTAMPTZ NULL,
    updated_at            TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (admin_user_id, client_ip)
);

CREATE INDEX idx_admin_login_lockouts_updated_at
    ON admin_login_lockouts (updated_at);

-- Least-privilege runtime grants for `gelyan_app` (identical in prod & #[sqlx::test]).
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'gelyan_app') THEN
        GRANT EXECUTE ON FUNCTION purge_expired_webhook_events(INTEGER) TO gelyan_app;
        GRANT SELECT, INSERT, UPDATE, DELETE ON admin_login_lockouts TO gelyan_app;
        REVOKE TRUNCATE, REFERENCES, TRIGGER ON admin_login_lockouts FROM gelyan_app;
    END IF;
END $$;
