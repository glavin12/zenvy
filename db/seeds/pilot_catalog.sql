-- Reviewed against the linked official pages on 2026-12-13. This seed stores
-- product evidence and makes no claims about vacancies or work eligibility.
BEGIN;

INSERT INTO zenv.companies (canonical_name, registrable_domain, website_url, status, checked_at)
VALUES
    ('Trigger.dev', 'trigger.dev', 'https://trigger.dev/', 'active', '2026-12-13 00:00:00+00'),
    ('Inngest', 'inngest.com', 'https://www.inngest.com/', 'active', '2026-12-13 00:00:00+00'),
    ('Svix', 'svix.com', 'https://www.svix.com/', 'active', '2026-12-13 00:00:00+00')
ON CONFLICT (registrable_domain) WHERE NOT shared_domain_exception DO NOTHING;

WITH source (id, domain, publisher, claim, excerpt, url, locator, attributes) AS (
    VALUES
    (
        '12000000-0000-4000-8000-000000000001'::uuid, 'trigger.dev', 'Trigger.dev',
        'Trigger.dev runs long-running background tasks with queues and retries.',
        'Long-running tasks with retries, queues, webhooks, observability, and elastic scaling.',
        'https://trigger.dev/docs/introduction', 'Introduction',
        '{"tags":["background jobs","queues","retries"],"functions":["backend"],"sector":"developer tools"}'::jsonb
    ),
    (
        '12000000-0000-4000-8000-000000000002'::uuid, 'inngest.com', 'Inngest',
        'Inngest resumes event-triggered workflows from recorded steps after failures.',
        'Inngest records completed steps, resumes after waits, retries failed work from where the function left off',
        'https://www.inngest.com/docs/platform-overview', 'What is Inngest?',
        '{"tags":["background jobs","event processing","retries"],"functions":["backend"],"sector":"developer tools"}'::jsonb
    ),
    (
        '12000000-0000-4000-8000-000000000003'::uuid, 'svix.com', 'Svix',
        'Svix provides webhook delivery with automatic retries.',
        'You need automatic retries to ensure deliverability.',
        'https://www.svix.com/', 'Automatic Retries',
        '{"tags":["retries","webhook delivery"],"functions":["backend"],"sector":"developer tools"}'::jsonb
    )
)
INSERT INTO zenv.evidence (id, company_id, scope, subject, field, claim, excerpt, publisher, source_tier,
    original_url, final_url, source_locator, fetched_at, content_hash, permission_scope, verification_state, source_attributes)
SELECT source.id, c.id, 'public', 'company', 'product', source.claim, source.excerpt, source.publisher,
    'official', source.url, source.url, source.locator, '2026-12-13 00:00:00+00',
    encode(sha256(convert_to(source.excerpt, 'UTF8')), 'hex'), 'catalog', 'verified', source.attributes
FROM source JOIN zenv.companies c ON c.registrable_domain = source.domain AND NOT c.shared_domain_exception
ON CONFLICT (id) DO NOTHING;

UPDATE zenv.companies c SET identity_evidence_id = e.id
FROM zenv.evidence e
WHERE e.company_id = c.id AND c.identity_evidence_id IS NULL
  AND e.id IN ('12000000-0000-4000-8000-000000000001',
    '12000000-0000-4000-8000-000000000002', '12000000-0000-4000-8000-000000000003');

INSERT INTO zenv.evidence (id, company_id, scope, subject, field, claim, excerpt, publisher, source_tier,
    original_url, final_url, source_locator, fetched_at, content_hash, permission_scope, verification_state)
SELECT '12000000-0000-4000-8000-000000000004', id, 'public', 'company', 'contact',
    'Trigger.dev publishes a general inquiry form.', 'Contact us', 'Trigger.dev', 'official',
    'https://trigger.dev/contact', 'https://trigger.dev/contact', 'Contact us', '2026-12-13 00:00:00+00',
    encode(sha256(convert_to('Contact us', 'UTF8')), 'hex'), 'catalog', 'verified'
FROM zenv.companies WHERE registrable_domain = 'trigger.dev' AND NOT shared_domain_exception
ON CONFLICT (id) DO NOTHING;

INSERT INTO zenv.contacts (id, company_id, evidence_id, label, purpose, channel, address, provenance, checked_at)
SELECT '13000000-0000-4000-8000-000000000001', company_id, id, 'General inquiry form', 'general_inquiries',
    'url', final_url, 'public', fetched_at FROM zenv.evidence WHERE id = '12000000-0000-4000-8000-000000000004'
ON CONFLICT (id) DO NOTHING;

COMMIT;
