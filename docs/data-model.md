# Data model

Use ordinary Postgres migrations and SQLx. Rust owns reads and writes for business operations. Store compact source excerpts and document pointers so the candidate can verify claims and the developer can replay ranking decisions.

## Catalog and evidence

| Record | Minimum fields and constraints |
| --- | --- |
| Company | Internal ID, canonical name and registrable domain, brand and product names, status, headquarters claim, identity proof and checked time. Headquarters may be unknown. Keep a reviewed exception path for shared domains. |
| Source identity and domain alias | Company ID, source type, stable external ID, original and normalized domain or URL, alias validity dates, evidence ID. Enforce unique source type plus external ID. |
| Evidence | Scope and optional owner, subject and field, normalized claim, short exact excerpt, source publisher and tier, original and final URL, page section or JSON pointer, source-observed time, fetched time, content hash, parser version, permission scope, verification state, and supersession or conflict references. Use `source_attributes` (`jsonb`) for compact, verified details that vary by source. |
| Event | Company ID, event type, version or round when known, effective and announcement dates, precision, evidence IDs, and deduplication key. Store publisher dates and observation time on evidence separately. |
| Role | Company and source identity, employer board and posting ID, title, level, employment type, source location text, work mode, geographic clauses, authorization and timezone requirements, application URL, published and updated times where known, first and last successful sightings, state, and evidence references. Enforce unique board plus external posting ID. |
| Contact | Company ID, person or team, relevance and current-role claim, scoped work address, intended channel purpose, public or inferred provenance, source URLs, mailbox result and check time, visibility scope and suppression state. |
| Source scan | Adapter, scope, source key, cursor, last attempted and successful times, completeness, response status and content hash. Successful complete scans drive missing-role transitions. |

Use nullable fields for unknown values. Model role state, source freshness, and candidate eligibility independently. Keep an evidence record’s version stable so an older recommendation can still explain which excerpt it used.

### Company facts and source JSON

Keep a company’s identity, domain, event dates, role status, and geographic eligibility fields in typed columns used for filtering, sorting, or joining. Store variable details on the evidence row. For example, a launch record can keep its product version and release topics in `source_attributes`, while a funding announcement can keep the named round and investor references. Both point to the same company, and each carries its own URL and date. Add a JSONB index for a field only when measured queries use it frequently. [Postgres JSON types and indexing](https://www.postgresql.org/docs/current/datatype-json.html)

The shared catalog is the reusable record of company facts. User match rows reference companies and evidence versions and contain the candidate-specific score, eligibility, and reason. Bookmarks, outreach, user preferences, and search caches stay owner-scoped. Keep full HTML, raw provider responses, and candidate data out of shared `source_attributes`.

### Users and companies

Use a many-to-many relationship between candidates and companies. Each canonical startup has one row in `companies`. Its jobs, events, and verified evidence refer to that shared company ID. Candidate-specific records connect the users to the catalog.

| Table | Relationship and constraint |
| --- | --- |
| `match_runs` | Each run belongs to one candidate. This is the owner for all match items in that run. |
| `match_items` | Each item links a run to a company with foreign keys. Use a unique constraint on `(match_run_id, company_id)` for one ranked card per company per run. Store the selected role when applicable, the candidate's score and eligibility, and the evidence versions behind the match. The same company can appear in later runs or in other users' results. |
| `saved_companies` | Each row links a candidate to a company with foreign keys. Use `(candidate_id, company_id)` as the primary key so repeated saves produce one bookmark. A save is an explicit user action and can persist across search runs. |

For example, two candidates can both match the same company ID. A Bengaluru candidate may qualify for a listed role, while a remote-only candidate gets a different result supported by their own profile. If either candidate saves the company, that bookmark belongs to them. When a company updates a job, refresh the shared role and preserve the evidence versions used by past match items.

## Candidate and outreach

| Record | Minimum fields and constraints |
| --- | --- |
| Candidate | Candidate ID, unique auth user ID, display name, and consent and deletion state. |
| Saved preference | Owner, typed key and scope, normalized value or authorized claim reference, required or preferred flag where applicable, confirmation source and time, and current preference revision. One active entry per scoped key. |
| GitHub connection | Owner, verified GitHub account ID, accessible installation references, connection and revocation state, expiry, and server-side encrypted credential reference. Keep token values out of records read by the worker or browser. |
| Candidate source | Owner, source kind, selected GitHub repo ID and commit or résumé page references, optional connection reference, visibility, approved file paths, ingestion state, and source revision. Store temporary upload references with expiry. |
| Model evidence packet | Owner-scoped input revision, short-lived opaque evidence IDs and mappings to sanitized spans and private source locators, and exact excerpt approval state for private sources. The outbound packet contains bounded sanitized excerpts. Give pending packets a TTL. |
| Profile version and claim | Owner, immutable version ID, source selection, and confirmed timestamp. Each claim has a type, statement, source excerpt and locator, ownership attribution, and accepted, rejected, or edited state. An explicit user statement keeps that provenance. |
| Match run | Candidate ID, profile ID, applicable preference revision, job ID, ranking version, and timestamp. |
| Match item | Match run ID, company ID and optional selected role ID, result type, feature values, fact IDs and versions, eligibility and reason, activity event ID, baseline score, Kimi adjustment, final score, and contact route status. |
| Saved company | Candidate ID, company ID, and saved timestamp. See [users and companies](#users-and-companies). |
| Outreach | Owner, selected company and role, recipient snapshot, evidence IDs, applicable preference revision for each draft, draft revisions, manual status, sent/reply/closed timestamps, and follow-up due time. Use one reminder per outreach attempt. |
| Job and usage | Job ID, kind, caller or owner, idempotency key, input version, state, cursor, lease and retry metadata, redacted error. Usage records include provider, reservation and actual units, budget window, and job attempt ID. |

## Persistence rules

- Write candidate changes against the expected profile revision. Discard stale model results when their input revision is superseded. Existing draft revisions retain their prior provenance. Regeneration uses the current confirmed version and evidence.
- Store preferences with owner-level access and update their revision in the same transaction as a save or removal. Store only the applicable revision and minimal reasons on completed runs. A new run resolves current preferences and authorized claim references. Forgetting a preference removes its reusable value and invalidates active packets and caches that contain it. Historical outreach remains user-owned.
- Index full-text fields from verified company, job, and event records. Add indexed keys for domain resolution, current jobs by company, evidence by subject, candidate records by owner, due reminders, runnable jobs, and budget windows. Use a scoped unique key on each idempotent mutation.
- Publish independently verified company facts to the shared catalog only where reuse is permitted. Keep candidate data, private drafts, candidate-scoped search responses, and restricted contacts outside the shared index. Expose private rows through authorized Rust requests. If any table becomes reachable via Supabase’s client-facing API, apply row-level access policies before exposure.
- If GitHub access is revoked or a private repo is deselected, invalidate pending packets, excerpt caches, and affected rankings. Prevent further use of private-source claims until their evidence is available again or the user supplies a fresh statement. Recheck selected-source access and consent before model dispatch and before publishing a job result. Existing user-owned drafts can remain editable with unavailable sources labeled.
- Delete temporary résumé uploads after review or expiry. Candidate deletion includes bookmarks, saved preferences, private source text and excerpts, profile versions, match runs and items, outreach, and associated private job payloads. Shared company records remain available to other candidates. Preserve an anonymous operational count only where owner and content can be removed. Retain provider credit usage without embedding candidate content.
- Keep application relationships and state constraints in portable Postgres. Start with a minimal runtime database role and a separate migration credential. Keep both server-side.

See [API contracts](api-contracts.md) for reads and mutations.
