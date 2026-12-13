-- Run as the schema owner after migrating. psql prompts on first-time role creation.
\set ON_ERROR_STOP on
BEGIN;
SELECT NOT EXISTS (SELECT FROM pg_roles WHERE rolname = 'zenv_api') AS needs_login
\gset
\if :needs_login
CREATE ROLE zenv_api LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOINHERIT NOBYPASSRLS;
\password zenv_api
\endif
GRANT USAGE ON SCHEMA zenv TO zenv_api;
GRANT SELECT ON zenv.companies, zenv.contacts, zenv.company_events TO zenv_api;
GRANT SELECT, INSERT, UPDATE ON zenv.candidates TO zenv_api;
GRANT SELECT, INSERT, DELETE ON zenv.evidence TO zenv_api;
GRANT SELECT, INSERT, UPDATE, DELETE ON zenv.preferences, zenv.jobs TO zenv_api;
GRANT SELECT, INSERT, DELETE ON zenv.profile_versions, zenv.idempotency, zenv.saved_companies TO zenv_api;
GRANT SELECT, INSERT ON zenv.profile_claims, zenv.match_runs TO zenv_api;
GRANT SELECT, INSERT, UPDATE ON zenv.match_items, zenv.outreach TO zenv_api;
GRANT SELECT, INSERT ON zenv.outreach_drafts, zenv.outreach_events TO zenv_api;
GRANT UPDATE (verification_state) ON zenv.evidence TO zenv_api;
GRANT SELECT, INSERT, UPDATE, DELETE ON zenv.profile_extractions, zenv.extraction_sources,
    zenv.extraction_passages, zenv.github_connections, zenv.github_selections TO zenv_api;
REVOKE UPDATE, DELETE ON zenv.profile_proposals FROM zenv_api;
REVOKE UPDATE ON zenv.github_oauth_states FROM zenv_api;
GRANT SELECT, INSERT, DELETE ON zenv.github_oauth_states TO zenv_api;
GRANT SELECT, INSERT ON zenv.github_deliveries, zenv.profile_proposals TO zenv_api;
GRANT SELECT, UPDATE ON zenv.match_runs TO zenv_api;
GRANT SELECT, INSERT, UPDATE ON zenv.provider_usage TO zenv_api;
GRANT SELECT ON zenv.roles, zenv.source_identities, zenv.domain_aliases TO zenv_api;
GRANT SELECT, INSERT, UPDATE ON zenv.source_scans TO zenv_api;
GRANT INSERT, UPDATE (checked_at, identity_evidence_id) ON zenv.companies TO zenv_api;
GRANT INSERT ON zenv.source_identities TO zenv_api;
GRANT INSERT, UPDATE ON zenv.roles TO zenv_api;
GRANT INSERT ON zenv.contacts TO zenv_api;
COMMIT;
