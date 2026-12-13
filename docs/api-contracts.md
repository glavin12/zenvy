# API contracts

The Rust API exposes versioned JSON endpoints to Next.js and a separate set of internal endpoints to the worker and scheduler. Route names below are the implementation contract. Use UTC timestamps, opaque IDs, and a stable error shape across clients.

The initial flow uses email and password sign-in and manually confirmed work evidence. The private GitHub endpoints, scheduled imports, and automated job rechecks are later capabilities.

## Browser endpoints

| Method and path | Request | Result |
| --- | --- | --- |
| `POST /v1/github/connect` and `GET /v1/github/callback` | Signed-in user starts the GitHub App flow. Callback conveys authorization code and state. | Rust verifies state bound to the user session, exchanges the code server-side, and returns connection status through the app. |
| `GET /v1/github/repos` | Public username or the user’s GitHub connection, with pagination cursor | Repository picker entries the user can access, using opaque IDs for private selections. |
| `DELETE /v1/github/connection` | Signed-in connection owner | Disable the connection, discard credentials and pending packets, and invalidate private evidence and results that depend on it. |
| `POST /v1/profile/extractions` | Multipart text PDF or pasted text, selected repo IDs or public URLs, portfolio URL, and preferences | Accepted job ID and source revision. For private selections, first prepares sanitized excerpts for review. |
| `POST /v1/profile/extractions/{id}/approval` | Expected source revision and the private excerpt IDs the user approves | Queue model extraction against that exact packet version, or continue with the remaining sources. |
| `GET /v1/profile` | Signed-in identity | Latest extraction summary, proposed claims with source references, and current confirmed version. |
| `POST /v1/profile/versions` | Expected revision, accepted or edited claims, removals, and preferences | New immutable confirmed profile version. Return a conflict if the view is stale. |
| `GET /v1/preferences` | Signed-in identity | Saved preferences, scope, confirmation source, and current preference revision. |
| `PUT /v1/preferences/{key}` and `DELETE /v1/preferences/{key}` | Explicit save or forget action, expected revision, and typed value for a save | Updated preference revision. Invalidates affected cached or pending results. |
| `POST /v1/match-runs` | Explicit **Find matches** action, confirmed version ID, optional current-run preferences, and optional additional-discovery intent | Accepted job ID or compatible cached match run with freshness information. |
| `GET /v1/match-runs/{id}` | Match run ID | Up to five cold-outreach startups and a separate open-role list, one main card per company, additional relevant roles on the card, eligibility status, source references, and last checked dates. Record the discovery outcome when applicable. |
| `GET /v1/evidence/{id}` | Referenced evidence ID | Authorized claim, excerpt, public URL when applicable, source time, and last check. |
| `POST /v1/matches/{id}/contacts` | Explicit lookup request for a scoped match, with contact intent where supplied | Verified public route, accepted lookup job, or a completed lookup with no public contact. The match stays available for the user’s own research. |
| `POST /v1/outreach` | Explicit request for email or application-note text, match, recipient or official application route, and user-approved company and work evidence IDs | Outreach ID and draft or accepted draft job. If evidence is missing, return the evidence action needed. |
| `PATCH /v1/outreach/{id}/draft` | Subject, body, and expected revision | Saved editable draft revision. |
| `POST /v1/outreach/{id}/events` | Manual sent, replied, closed, or rescheduled event with time or due date as applicable | Current status, revision, and reminder date. |
| `GET /v1/outreach` | Status or due filter and pagination | The user’s outreach and follow-up items. |
| `GET /v1/jobs/{id}` | Owned job ID | State, optional result ID, progress, and safe retry information. |
| `POST /v1/profile/deletion` | Signed-in account, explicit deletion action | Deletion job ID and immediate suppression of the private profile from ordinary views. |

Include an idempotency key on creation, refresh, draft generation, and manual event submissions. Same key and body returns the prior response. Same key with a different body returns a conflict. Opening Gmail is a client action. It does not submit a sent event. Poll async jobs with backoff and a visible last result. Polling can stop at a terminal job state or when the user leaves the page.

## Worker and scheduler

| Method and path | Contract |
| --- | --- |
| `POST /internal/schedules/catalog/queue` | Authenticated scheduler submits the scheduled day. Rust upserts the daily job and returns its ID. |
| `POST /internal/jobs/claim` | Worker requests a supported kind, then receives a lease, input revision, and permitted job capabilities when work is available. |
| `POST /internal/jobs/{id}/heartbeat` | Extend an active lease under the same worker identity. |
| `POST /internal/jobs/{id}/steps/{step}` | Fetch or prepare inputs, execute an approved source action, or reserve provider usage. Rust binds capabilities to job kind and lease. GitHub reader steps accept selected source IDs with fixed read limits. Model steps receive sanitized packets only. |
| `POST /internal/jobs/{id}/finish` | Submit typed results, evidence references, actual provider usage, and status. Rust validates before atomically saving the accepted output and its completion state. |
| `POST /webhooks/github` | Accept verified GitHub event deliveries, deduplicate by delivery ID, and invalidate affected private access or evidence. Authenticate this endpoint with GitHub’s delivery signature. |

Use service credentials distinct from user sessions. Restrict the scheduler to enqueueing and scope worker permissions to its workload. Keep per-job input and output envelopes small. Complete a job once per input revision. A late lease or superseded revision cannot publish a result.

## Common states and responses

| Outcome | Expected handling |
| --- | --- |
| Queued or running | Return HTTP 202 for newly queued work and the job reference. Job polling can report queued or running. |
| Completed or completed with fallback | Attach result ID and optional structured reason such as stale sources, baseline ranking, or template draft. |
| Invalid input or missing evidence | Return HTTP 422 with a field or evidence action the user can take. |
| Authentication, authorization, or unknown resource | Use HTTP 401 for missing identity, and scope resource lookup to the owner. Return HTTP 404 where disclosing another user’s record would leak existence. |
| Revision conflict | Return HTTP 409 and the current revision where authorized. |
| Rate or credit limits | Return HTTP 429 when work cannot start and optionally a retry time. If the application can serve an existing result or fallback, return that with its freshness or limitation. |
| Transient backend failure | Mark retryable work with the retry time and give the browser a short user-safe message. Provider error bodies stay in restricted logs after redaction. |

A job can be queued, running, succeeded, succeeded with fallback, failed, or superseded. A private evidence preview can finish preparation and leave the **source revision** awaiting approval. The model job starts only after that approval. User-visible eligibility and outreach states are separate from job states. See [the architecture](architecture.md#background-jobs) for lease and budget behavior.

## Implemented pilot

All `/v1` routes verify a Supabase access token and check the confirmed email against the pilot allowlist. Success responses use JSON. Errors use `{"error":{"code":"…","message":"…","details":null}}`, with an object in `details` for field and revision errors. Creation, lookup refresh, draft generation, and manual events require an `Idempotency-Key` header. Keys are scoped to the candidate and operation.

| Route | Pilot request fields and response |
| --- | --- |
| `GET /v1/profile` | Returns the profile revision and current confirmed version. An account with no version starts at revision 0. |
| `POST /v1/profile/versions` | Send `expected_revision` and `claims`. Each added claim has `claim_type` (`project`, `skill`, or `task`), `statement`, `tags`, and `ownership`. Include the current claim `id` to edit it or list the ID in `removals`. Optional `preferences` is an object of keys to `{value, required}` and uses `expected_preference_revision`. Returns the new version and revision. |
| `GET /v1/preferences` | Returns saved preferences with revision, scope, and confirmation provenance. |
| `PUT /v1/preferences/{key}`, `DELETE /v1/preferences/{key}` | Use `expected_revision` from the preferences response. PUT also takes `value` and optional `required`. The pilot keys are `target_functions` and `sectors` (tag arrays) and `exploratory_outreach` (boolean). |
| `POST /v1/match-runs` | Send `profile_version_id` with optional `current_run_preferences` and `additional_discovery`. The latter reports live discovery as unavailable in the pilot. Returns `job_id` and `match_run_id`. |
| `GET /v1/match-runs/{id}`, `GET /v1/jobs/{id}` | Read the owned run or job. In the seeded pilot the run lists up to five companies in `cold_outreach`, and `open_roles` is empty. |
| `GET /v1/evidence/{id}` | Read an owned work claim or a source linked to an owned result. |
| `POST /v1/matches/{id}/contacts` | Send `{}` or an `intent` of `work_inquiries`, `general_inquiries`, or `applications`. Returns a catalog route or `no_public_contact_found`. |
| `POST /v1/outreach` | Send `match_id`, the match’s company and work `evidence_ids`, and `recipient` as `{"type":"work_email","address":"…"}` or `{"type":"public_contact","contact_id":"…"}`. Returns the editable draft and revision. |
| `PATCH /v1/outreach/{id}/draft` | Send `expected_revision`, `subject`, and `body`. |
| `POST /v1/outreach/{id}/events` | Send `expected_revision` and `kind` (`sent`, `replied`, `closed`, or `rescheduled`). `occurred_at` defaults to now. Send `due_at` to reschedule or override the seven-day default on a sent event. |
| `GET /v1/outreach` | Supports `status`, `due`, `limit`, and the previous page’s `next_cursor` as `cursor`. |
| `POST /v1/profile/deletion` | Send `{"confirm":true}`. Deletes application profile data and returns a job receipt. A minimal account tombstone suppresses reprovisioning the profile. Supabase Auth account administration is separate. |

The remaining onboarding, private GitHub, worker, and scheduler routes in this document describe later milestones.
