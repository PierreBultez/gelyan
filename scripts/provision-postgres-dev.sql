-- ============================================================================
-- Gelyan — DEV & CI ONLY PostgreSQL 18+ Provisioning
-- ============================================================================
-- WARNING: NEVER run the CREATEDB / role-membership statements below in production!
-- They exist solely so `#[sqlx::test]` (connecting as `gelyan_migrator`) can:
--   1. Create and drop isolated ephemeral test databases (`CREATEDB`), and
--   2. Switch to `SET LOCAL ROLE gelyan_app` inside privilege tests.
-- ============================================================================

\ir provision-postgres.sql

ALTER ROLE gelyan_migrator CREATEDB;
GRANT gelyan_app, gelyan_privacy TO gelyan_migrator;
