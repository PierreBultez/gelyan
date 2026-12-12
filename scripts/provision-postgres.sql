-- ============================================================================
-- Gelyan — Native PostgreSQL 18+ Cluster Role & Database Provisioning
-- ============================================================================
-- Execute ONCE per PostgreSQL 18+ cluster as a superuser (`postgres`):
--   sudo -u postgres psql -v migrator_password="'CHANGE_ME_MIGRATOR'" \
--                         -v app_password="'CHANGE_ME_APP'" \
--                         -v privacy_password="'CHANGE_ME_PRIVACY'" \
--                         -f scripts/provision-postgres.sql
--
-- For local development quickstart with default dev passwords, run:
--   sudo -u postgres psql -f scripts/provision-postgres-dev.sql
--
-- Per-database GRANT / ALTER DEFAULT PRIVILEGES / REVOKE statements live
-- INSIDE sqlx Migration 1 so production and #[sqlx::test] DBs match identically.
-- ============================================================================

\if :{?migrator_password}
\else
\set migrator_password '''gelyan_migrator_dev'''
\endif

\if :{?privacy_password}
\else
\set privacy_password '''gelyan_privacy_dev'''
\endif

\if :{?app_password}
\else
\set app_password '''gelyan_app_dev'''
\endif

SELECT format(
    'CREATE ROLE gelyan_migrator LOGIN PASSWORD %s',
    :'migrator_password'
)
WHERE NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'gelyan_migrator')
\gexec

SELECT format(
    'CREATE ROLE gelyan_app LOGIN PASSWORD %s',
    :'app_password'
)
WHERE NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'gelyan_app')
\gexec

SELECT format('CREATE ROLE gelyan_privacy LOGIN PASSWORD %s', :'privacy_password')
WHERE NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'gelyan_privacy')
\gexec

-- The privacy service can use the ordinary schema. The ordinary service cannot switch to it.
GRANT gelyan_app TO gelyan_privacy WITH INHERIT TRUE, SET FALSE;

-- Owning the database lets gelyan_migrator install trusted extensions (ltree, pg_trgm, btree_gist)
-- without ever needing SUPERUSER privileges.
SELECT 'CREATE DATABASE gelyan OWNER gelyan_migrator'
WHERE NOT EXISTS (SELECT 1 FROM pg_database WHERE datname = 'gelyan')
\gexec
