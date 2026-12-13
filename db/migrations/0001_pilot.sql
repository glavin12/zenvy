CREATE SCHEMA zenv;
REVOKE ALL ON SCHEMA zenv FROM PUBLIC;

CREATE TABLE zenv.candidates (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    auth_user_id uuid NOT NULL UNIQUE,
    display_name text,
    consented_at timestamptz,
    deleted_at timestamptz,
    profile_revision bigint NOT NULL DEFAULT 0 CHECK (profile_revision >= 0),
    preference_revision bigint NOT NULL DEFAULT 0 CHECK (preference_revision >= 0)
);

CREATE TABLE zenv.preferences (
    candidate_id uuid NOT NULL REFERENCES zenv.candidates ON DELETE CASCADE,
    key text NOT NULL CHECK (key IN ('target_functions', 'sectors', 'exploratory_outreach')),
    scope text NOT NULL DEFAULT 'persistent' CHECK (scope = 'persistent'),
    value jsonb NOT NULL,
    required boolean NOT NULL DEFAULT false,
    confirmation_source text NOT NULL DEFAULT 'user',
    confirmed_at timestamptz NOT NULL DEFAULT now(),
    revision bigint NOT NULL CHECK (revision > 0),
    PRIMARY KEY (candidate_id, key, scope)
);

CREATE TABLE zenv.companies (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    canonical_name text NOT NULL,
    registrable_domain text NOT NULL,
    website_url text NOT NULL CHECK (website_url LIKE 'https://%'),
    status text NOT NULL CHECK (status IN ('active', 'inactive', 'unknown')),
    headquarters_claim text,
    identity_evidence_id uuid,
    checked_at timestamptz NOT NULL,
    shared_domain_exception boolean NOT NULL DEFAULT false
);

CREATE UNIQUE INDEX companies_canonical_domain ON zenv.companies (registrable_domain)
    WHERE NOT shared_domain_exception;
CREATE INDEX companies_domain ON zenv.companies (registrable_domain);

CREATE TABLE zenv.evidence (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    owner_id uuid REFERENCES zenv.candidates ON DELETE CASCADE,
    company_id uuid REFERENCES zenv.companies,
    scope text NOT NULL CHECK (scope IN ('public', 'private')),
    subject text NOT NULL,
    field text NOT NULL,
    claim text NOT NULL,
    excerpt text NOT NULL CHECK (length(excerpt) BETWEEN 1 AND 2000),
    publisher text NOT NULL,
    source_tier text NOT NULL,
    original_url text,
    final_url text,
    source_locator text,
    observed_at timestamptz,
    fetched_at timestamptz NOT NULL DEFAULT now(),
    content_hash text,
    parser_version text NOT NULL DEFAULT 'manual-v1',
    permission_scope text NOT NULL,
    verification_state text NOT NULL CHECK (verification_state IN ('verified', 'unverified', 'withdrawn')),
    supersedes_id uuid REFERENCES zenv.evidence ON DELETE SET NULL,
    conflict_id uuid REFERENCES zenv.evidence ON DELETE SET NULL,
    source_attributes jsonb NOT NULL DEFAULT '{}' CHECK (jsonb_typeof(source_attributes) = 'object'),
    CHECK (jsonb_typeof(source_attributes->'tags') = 'array'),
    CHECK (jsonb_typeof(source_attributes->'functions') = 'array'),
    CHECK ((scope = 'public' AND owner_id IS NULL AND company_id IS NOT NULL)
        OR (scope = 'private' AND owner_id IS NOT NULL AND company_id IS NULL)),
    UNIQUE (owner_id, id),
    UNIQUE (company_id, id)
);
CREATE INDEX evidence_subject ON zenv.evidence (company_id, field, fetched_at DESC);
CREATE INDEX evidence_supersedes ON zenv.evidence (supersedes_id) WHERE supersedes_id IS NOT NULL;
CREATE INDEX evidence_match_tags ON zenv.evidence USING gin ((source_attributes->'tags'));
ALTER TABLE zenv.companies ADD FOREIGN KEY (id, identity_evidence_id) REFERENCES zenv.evidence (company_id, id);

CREATE TABLE zenv.company_events (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    company_id uuid NOT NULL REFERENCES zenv.companies,
    evidence_id uuid NOT NULL,
    event_type text NOT NULL,
    effective_date date,
    announced_date date,
    date_precision text NOT NULL CHECK (date_precision IN ('day', 'month', 'year', 'unknown')),
    deduplication_key text NOT NULL,
    FOREIGN KEY (company_id, evidence_id) REFERENCES zenv.evidence (company_id, id),
    UNIQUE (company_id, id),
    UNIQUE (company_id, deduplication_key)
);

CREATE TABLE zenv.contacts (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    company_id uuid NOT NULL REFERENCES zenv.companies,
    evidence_id uuid NOT NULL,
    label text NOT NULL,
    purpose text NOT NULL CHECK (purpose IN ('work_inquiries', 'general_inquiries', 'applications')),
    channel text NOT NULL CHECK (channel IN ('email', 'url')),
    address text NOT NULL,
    provenance text NOT NULL CHECK (provenance IN ('public', 'inferred')),
    mailbox_status text,
    checked_at timestamptz NOT NULL,
    suppressed_at timestamptz,
    FOREIGN KEY (company_id, evidence_id) REFERENCES zenv.evidence (company_id, id)
);
CREATE INDEX contacts_company ON zenv.contacts (company_id, checked_at DESC);

CREATE TABLE zenv.profile_versions (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    candidate_id uuid NOT NULL REFERENCES zenv.candidates ON DELETE CASCADE,
    revision bigint NOT NULL CHECK (revision > 0),
    confirmed_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (candidate_id, revision),
    UNIQUE (candidate_id, id)
);

CREATE TABLE zenv.profile_claims (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    profile_id uuid NOT NULL,
    candidate_id uuid NOT NULL,
    evidence_id uuid NOT NULL,
    claim_type text NOT NULL CHECK (claim_type IN ('project', 'skill', 'task')),
    statement text NOT NULL,
    tags text[] NOT NULL CHECK (cardinality(tags) BETWEEN 1 AND 10),
    ownership text NOT NULL,
    state text NOT NULL CHECK (state IN ('accepted', 'edited', 'rejected')),
    FOREIGN KEY (candidate_id, profile_id) REFERENCES zenv.profile_versions (candidate_id, id) ON DELETE CASCADE,
    FOREIGN KEY (candidate_id, evidence_id) REFERENCES zenv.evidence (owner_id, id) ON DELETE CASCADE
);
CREATE INDEX claims_profile ON zenv.profile_claims (candidate_id, profile_id);

CREATE TABLE zenv.jobs (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    candidate_id uuid NOT NULL REFERENCES zenv.candidates ON DELETE CASCADE,
    kind text NOT NULL CHECK (kind IN ('match_run', 'profile_deletion')),
    input_revision bigint,
    state text NOT NULL CHECK (state IN ('queued', 'running', 'succeeded', 'succeeded_with_fallback', 'failed', 'superseded')),
    result_id uuid,
    retry_at timestamptz,
    created_at timestamptz NOT NULL DEFAULT now(),
    finished_at timestamptz,
    UNIQUE (candidate_id, id)
);
CREATE INDEX jobs_candidate ON zenv.jobs (candidate_id, created_at DESC);

CREATE TABLE zenv.match_runs (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    candidate_id uuid NOT NULL,
    profile_id uuid NOT NULL,
    preference_revision bigint NOT NULL,
    job_id uuid NOT NULL UNIQUE,
    ranking_version text NOT NULL,
    discovery_outcome text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    FOREIGN KEY (candidate_id, profile_id) REFERENCES zenv.profile_versions (candidate_id, id) ON DELETE CASCADE,
    FOREIGN KEY (candidate_id, job_id) REFERENCES zenv.jobs (candidate_id, id) ON DELETE CASCADE,
    UNIQUE (candidate_id, id)
);
CREATE INDEX match_runs_candidate ON zenv.match_runs (candidate_id, created_at DESC);

CREATE TABLE zenv.match_items (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    candidate_id uuid NOT NULL,
    match_run_id uuid NOT NULL,
    company_id uuid NOT NULL REFERENCES zenv.companies,
    company_evidence_id uuid NOT NULL,
    work_evidence_id uuid NOT NULL,
    activity_event_id uuid,
    result_type text NOT NULL CHECK (result_type = 'cold_outreach'),
    eligibility text NOT NULL CHECK (eligibility = 'unestablished'),
    reason text NOT NULL,
    feature_values jsonb NOT NULL,
    baseline_score integer NOT NULL CHECK (baseline_score BETWEEN 0 AND 100),
    final_score integer NOT NULL CHECK (final_score BETWEEN 0 AND 100),
    checked_at timestamptz NOT NULL,
    contact_route_status text,
    FOREIGN KEY (candidate_id, match_run_id) REFERENCES zenv.match_runs (candidate_id, id) ON DELETE CASCADE,
    FOREIGN KEY (candidate_id, work_evidence_id) REFERENCES zenv.evidence (owner_id, id) ON DELETE CASCADE,
    FOREIGN KEY (company_id, company_evidence_id) REFERENCES zenv.evidence (company_id, id),
    FOREIGN KEY (company_id, activity_event_id) REFERENCES zenv.company_events (company_id, id),
    UNIQUE (match_run_id, company_id),
    UNIQUE (candidate_id, id)
);

CREATE TABLE zenv.saved_companies (
    candidate_id uuid NOT NULL REFERENCES zenv.candidates ON DELETE CASCADE,
    company_id uuid NOT NULL REFERENCES zenv.companies,
    saved_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (candidate_id, company_id)
);

CREATE TABLE zenv.outreach (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    candidate_id uuid NOT NULL REFERENCES zenv.candidates ON DELETE CASCADE,
    match_id uuid NOT NULL,
    recipient jsonb NOT NULL,
    revision bigint NOT NULL DEFAULT 1 CHECK (revision > 0),
    status text NOT NULL DEFAULT 'draft' CHECK (status IN ('draft', 'sent', 'replied', 'closed')),
    sent_at timestamptz,
    replied_at timestamptz,
    closed_at timestamptz,
    due_at timestamptz,
    created_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (candidate_id, id),
    FOREIGN KEY (candidate_id, match_id) REFERENCES zenv.match_items (candidate_id, id) ON DELETE CASCADE
);
CREATE INDEX outreach_candidate ON zenv.outreach (candidate_id, created_at DESC, id DESC);
CREATE INDEX outreach_due ON zenv.outreach (candidate_id, due_at) WHERE due_at IS NOT NULL;

CREATE TABLE zenv.outreach_drafts (
    candidate_id uuid NOT NULL,
    outreach_id uuid NOT NULL,
    revision bigint NOT NULL CHECK (revision > 0),
    preference_revision bigint NOT NULL,
    subject text NOT NULL,
    body text NOT NULL,
    company_evidence_id uuid NOT NULL REFERENCES zenv.evidence,
    work_evidence_id uuid NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (outreach_id, revision),
    FOREIGN KEY (candidate_id, outreach_id) REFERENCES zenv.outreach (candidate_id, id) ON DELETE CASCADE,
    FOREIGN KEY (candidate_id, work_evidence_id) REFERENCES zenv.evidence (owner_id, id) ON DELETE CASCADE
);

CREATE TABLE zenv.outreach_events (
    candidate_id uuid NOT NULL,
    outreach_id uuid NOT NULL,
    revision bigint NOT NULL CHECK (revision > 0),
    kind text NOT NULL CHECK (kind IN ('sent', 'replied', 'closed', 'rescheduled')),
    occurred_at timestamptz NOT NULL,
    due_at timestamptz,
    PRIMARY KEY (outreach_id, revision),
    FOREIGN KEY (candidate_id, outreach_id) REFERENCES zenv.outreach (candidate_id, id) ON DELETE CASCADE
);

CREATE TABLE zenv.idempotency (
    candidate_id uuid NOT NULL REFERENCES zenv.candidates ON DELETE CASCADE,
    operation text NOT NULL,
    key text NOT NULL,
    request_hash bytea NOT NULL CHECK (octet_length(request_hash) = 32),
    response_status smallint NOT NULL CHECK (response_status BETWEEN 200 AND 299),
    response_body jsonb NOT NULL,
    PRIMARY KEY (candidate_id, operation, key)
);

REVOKE ALL ON ALL TABLES IN SCHEMA zenv FROM PUBLIC;

ALTER TABLE zenv.evidence ENABLE ROW LEVEL SECURITY;
CREATE POLICY evidence_read ON zenv.evidence FOR SELECT USING (true);
CREATE POLICY evidence_insert_private ON zenv.evidence FOR INSERT
    WITH CHECK (scope = 'private' AND owner_id IS NOT NULL);
CREATE POLICY evidence_delete_private ON zenv.evidence FOR DELETE
    USING (scope = 'private' AND owner_id IS NOT NULL);
