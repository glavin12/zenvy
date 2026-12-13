ALTER TABLE zenv.candidates ADD COLUMN source_revision bigint NOT NULL DEFAULT 0 CHECK (source_revision >= 0);

ALTER TABLE zenv.jobs ALTER COLUMN candidate_id DROP NOT NULL;
ALTER TABLE zenv.jobs DROP CONSTRAINT jobs_kind_check;
ALTER TABLE zenv.jobs ADD CHECK (kind IN ('match_run', 'profile_deletion', 'profile_extraction', 'match_discovery', 'catalog_refresh', 'match_rerank'));
ALTER TABLE zenv.jobs ADD CHECK ((candidate_id IS NULL) = (kind = 'catalog_refresh'));
ALTER TABLE zenv.jobs ADD COLUMN work_key text UNIQUE;
ALTER TABLE zenv.jobs ADD COLUMN lease_id uuid;
ALTER TABLE zenv.jobs ADD COLUMN worker_id text;
ALTER TABLE zenv.jobs ADD COLUMN lease_expires_at timestamptz;
ALTER TABLE zenv.jobs ADD COLUMN attempt integer NOT NULL DEFAULT 0 CHECK (attempt >= 0);
ALTER TABLE zenv.jobs ADD COLUMN payload jsonb NOT NULL DEFAULT '{}' CHECK (jsonb_typeof(payload) = 'object');
ALTER TABLE zenv.jobs ADD COLUMN reason text;
CREATE INDEX jobs_runnable ON zenv.jobs (kind, created_at, id)
    WHERE state IN ('queued', 'running');

CREATE TABLE zenv.provider_usage (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    job_id uuid REFERENCES zenv.jobs ON DELETE SET NULL,
    lease_id uuid NOT NULL,
    provider text NOT NULL,
    window_start date NOT NULL,
    reserved_units integer NOT NULL CHECK (reserved_units > 0),
    actual_units integer CHECK (actual_units BETWEEN 0 AND reserved_units),
    UNIQUE (job_id, lease_id, provider)
);
CREATE INDEX usage_provider_window ON zenv.provider_usage (provider, window_start);

CREATE TABLE zenv.github_connections (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    candidate_id uuid NOT NULL UNIQUE REFERENCES zenv.candidates ON DELETE CASCADE,
    github_user_id bigint NOT NULL,
    encrypted_tokens bytea NOT NULL,
    access_expires_at timestamptz NOT NULL,
    revoked_at timestamptz,
    UNIQUE (candidate_id, id)
);
CREATE TABLE zenv.github_oauth_states (
    state_hash bytea PRIMARY KEY,
    candidate_id uuid NOT NULL REFERENCES zenv.candidates ON DELETE CASCADE,
    expires_at timestamptz NOT NULL DEFAULT now() + interval '10 minutes'
);
CREATE INDEX github_oauth_states_owner ON zenv.github_oauth_states (candidate_id);
CREATE TABLE zenv.github_selections (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    candidate_id uuid NOT NULL,
    connection_id uuid NOT NULL,
    repo_id bigint NOT NULL,
    installation_id bigint NOT NULL,
    UNIQUE (connection_id, repo_id),
    FOREIGN KEY (candidate_id, connection_id) REFERENCES zenv.github_connections (candidate_id, id) ON DELETE CASCADE
);
CREATE INDEX github_selections_installation ON zenv.github_selections (installation_id);
CREATE TABLE zenv.github_deliveries (
    id uuid PRIMARY KEY,
    event text NOT NULL,
    received_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE zenv.profile_extractions (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    candidate_id uuid NOT NULL REFERENCES zenv.candidates ON DELETE CASCADE,
    revision bigint NOT NULL CHECK (revision > 0),
    job_id uuid,
    state text NOT NULL CHECK (state IN ('awaiting_approval', 'queued', 'review_ready', 'superseded', 'failed')),
    created_at timestamptz NOT NULL DEFAULT now(),
    expires_at timestamptz NOT NULL DEFAULT now() + interval '24 hours',
    UNIQUE (candidate_id, revision),
    UNIQUE (candidate_id, id),
    FOREIGN KEY (candidate_id, job_id) REFERENCES zenv.jobs (candidate_id, id) ON DELETE SET NULL (job_id)
);
CREATE INDEX profile_extractions_expiring ON zenv.profile_extractions (expires_at);
CREATE TABLE zenv.extraction_sources (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    candidate_id uuid NOT NULL,
    extraction_id uuid NOT NULL,
    kind text NOT NULL CHECK (kind IN ('resume_pdf', 'resume_text', 'github_public', 'github_private', 'portfolio')),
    locator text,
    public_url text,
    connection_id uuid,
    github_repo_id bigint,
    commit_sha text,
    file_kind text CHECK (file_kind IN ('readme','file')),
    state text NOT NULL CHECK (state IN ('available', 'unavailable', 'revoked')),
    FOREIGN KEY (candidate_id, extraction_id) REFERENCES zenv.profile_extractions (candidate_id, id) ON DELETE CASCADE,
    UNIQUE (candidate_id, extraction_id, id),
    CHECK ((kind = 'github_private') = (connection_id IS NOT NULL))
);
CREATE INDEX extraction_sources_connection ON zenv.extraction_sources (connection_id) WHERE connection_id IS NOT NULL;
CREATE TABLE zenv.extraction_passages (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    candidate_id uuid NOT NULL,
    extraction_id uuid NOT NULL,
    source_id uuid NOT NULL,
    excerpt text NOT NULL CHECK (length(excerpt) BETWEEN 1 AND 700),
    sanitized_excerpt text NOT NULL CHECK (length(sanitized_excerpt) BETWEEN 1 AND 700),
    locator text,
    tags text[] NOT NULL,
    approval text NOT NULL CHECK (approval IN ('public_or_resume', 'pending', 'approved', 'excluded')),
    FOREIGN KEY (candidate_id, extraction_id, source_id) REFERENCES zenv.extraction_sources (candidate_id, extraction_id, id) ON DELETE CASCADE
);
CREATE INDEX extraction_passages_packet ON zenv.extraction_passages (candidate_id, extraction_id);
CREATE TABLE zenv.profile_proposals (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    passage_id uuid NOT NULL REFERENCES zenv.extraction_passages ON DELETE CASCADE,
    claim_type text NOT NULL CHECK (claim_type IN ('project', 'skill', 'task')),
    statement text NOT NULL CHECK (length(statement) BETWEEN 1 AND 500),
    created_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (passage_id, claim_type, statement)
);
ALTER TABLE zenv.evidence ADD COLUMN github_connection_id uuid;
ALTER TABLE zenv.evidence ADD COLUMN github_repo_id bigint;
CREATE INDEX evidence_github_connection ON zenv.evidence (github_connection_id) WHERE github_connection_id IS NOT NULL;
CREATE POLICY evidence_update_private ON zenv.evidence FOR UPDATE
    USING (scope = 'private' AND owner_id IS NOT NULL)
    WITH CHECK (scope = 'private' AND owner_id IS NOT NULL);

CREATE TABLE zenv.source_identities (
    source_type text NOT NULL,
    external_id text NOT NULL,
    company_id uuid NOT NULL REFERENCES zenv.companies,
    source_url text NOT NULL,
    evidence_id uuid,
    PRIMARY KEY (source_type, external_id),
    FOREIGN KEY (company_id, evidence_id) REFERENCES zenv.evidence (company_id, id)
);
CREATE TABLE zenv.domain_aliases (
    domain text NOT NULL,
    company_id uuid NOT NULL REFERENCES zenv.companies,
    valid_from date NOT NULL DEFAULT current_date,
    valid_until date,
    evidence_id uuid NOT NULL,
    CHECK (valid_until IS NULL OR valid_until >= valid_from),
    PRIMARY KEY (domain, valid_from),
    FOREIGN KEY (company_id, evidence_id) REFERENCES zenv.evidence (company_id, id)
);
CREATE UNIQUE INDEX domain_alias_current ON zenv.domain_aliases (domain) WHERE valid_until IS NULL;
CREATE TABLE zenv.source_scans (
    adapter text NOT NULL,
    scope text NOT NULL,
    source_key text NOT NULL,
    cursor text,
    last_attempt_at timestamptz NOT NULL DEFAULT now(),
    last_success_at timestamptz,
    complete boolean NOT NULL DEFAULT false,
    response_status text NOT NULL,
    content_hash text,
    PRIMARY KEY (adapter, scope, source_key)
);

CREATE TABLE zenv.roles (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    company_id uuid NOT NULL REFERENCES zenv.companies,
    evidence_id uuid NOT NULL,
    board text NOT NULL,
    external_id text NOT NULL,
    title text NOT NULL,
    target_function text,
    level text,
    employment_type text,
    location text,
    work_mode text CHECK (work_mode IN ('remote', 'hybrid', 'on-site', 'onsite')),
    countries text[],
    work_authorizations text[],
    timezones text[],
    relocation_required boolean,
    apply_url text NOT NULL CHECK (apply_url LIKE 'https://%'),
    tags text[] NOT NULL DEFAULT '{}',
    published_at timestamptz,
    updated_at timestamptz,
    first_seen_at timestamptz NOT NULL DEFAULT now(),
    last_seen_at timestamptz NOT NULL DEFAULT now(),
    state text NOT NULL CHECK (state IN ('open', 'closed', 'unknown')),
    FOREIGN KEY (company_id, evidence_id) REFERENCES zenv.evidence (company_id, id),
    UNIQUE (board, external_id),
    UNIQUE (company_id, id)
);
CREATE INDEX roles_open_company ON zenv.roles (company_id, last_seen_at DESC) WHERE state = 'open';
CREATE INDEX roles_search ON zenv.roles USING gin (to_tsvector('simple', title || ' ' || coalesce(target_function, '')));
CREATE INDEX roles_tags ON zenv.roles USING gin (tags);
CREATE INDEX company_search ON zenv.companies USING gin (to_tsvector('simple', canonical_name));
CREATE INDEX event_search ON zenv.company_events USING gin (to_tsvector('simple', event_type));

ALTER TABLE zenv.match_items DROP CONSTRAINT match_items_result_type_check;
ALTER TABLE zenv.match_items DROP CONSTRAINT match_items_eligibility_check;
ALTER TABLE zenv.match_items ADD COLUMN selected_role_id uuid;
ALTER TABLE zenv.match_items ADD COLUMN role_cards jsonb NOT NULL DEFAULT '[]' CHECK (jsonb_typeof(role_cards) = 'array');
ALTER TABLE zenv.match_items ADD COLUMN model_adjustment integer NOT NULL DEFAULT 0 CHECK (model_adjustment IN (-8, 0, 8));
ALTER TABLE zenv.match_items ADD FOREIGN KEY (company_id, selected_role_id) REFERENCES zenv.roles (company_id, id);
ALTER TABLE zenv.match_items ADD CHECK (
    (result_type = 'cold_outreach' AND eligibility = 'unestablished' AND selected_role_id IS NULL)
    OR (result_type = 'open_role' AND eligibility IN ('eligible', 'check_eligibility') AND selected_role_id IS NOT NULL)
);
ALTER TABLE zenv.match_runs ADD COLUMN invalidated_at timestamptz;

ALTER TABLE zenv.preferences DROP CONSTRAINT preferences_key_check;
ALTER TABLE zenv.preferences ADD CHECK (key IN ('target_functions', 'sectors', 'exploratory_outreach',
    'levels', 'employment_types', 'work_modes', 'work_countries', 'work_authorizations', 'timezones', 'willing_to_relocate'));

ALTER TABLE zenv.roles ADD COLUMN missing_scans integer NOT NULL DEFAULT 0 CHECK (missing_scans >= 0);
CREATE POLICY evidence_insert_verified_catalog ON zenv.evidence FOR INSERT
    WITH CHECK (scope = 'public' AND owner_id IS NULL AND permission_scope = 'catalog' AND
      source_tier = 'official' AND verification_state = 'verified' AND parser_version IN ('discovery-v1', 'lever-v1'));
