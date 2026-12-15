# Zenv Rust API

The Rust API covers confirmed profiles, résumé and source review, saved preferences, catalog-backed matching, open roles, contact lookup, editable outreach, and profile deletion. Configured jobs can use a worker lease for extraction, reranking, and scheduled catalog refresh. The API keeps a deterministic fallback for extraction, ranking, and outreach.

## Supabase setup

| Setting | Where to get it |
| --- | --- |
| `MIGRATION_DATABASE_URL` | The project’s **Connect** dialog and its migration account password. Use the direct URL when IPv6 is available, or the session pooler on port 5432 on IPv4. Supply this only to migration and seed commands. |
| `DATABASE_URL` | The runtime login created by [setup-runtime.sql](../../db/setup-runtime.sql). For the session pooler, use the copied host, username `zenv_api.PROJECT_REF`, and the password set in the prompt. Use `zenv_api` for a direct connection. URL-encode password characters where needed. |
| `SUPABASE_URL` | The project URL shown in **Connect**, typically `https://PROJECT_REF.supabase.co`. |
| `SUPABASE_PUBLISHABLE_KEY` | The `sb_publishable_…` key under **Settings → API Keys**. |
| `PILOT_ALLOWED_EMAILS` | Comma-separated verified email addresses allowed into the pilot. |

Use `sslmode=verify-full` and a trusted CA certificate for hosted database connections. Store database passwords in local environment files or the deployment secret store. The API verifies the browser's bearer token against Supabase Auth, using the project URL and publishable key. Its application queries run over SQLx with the Postgres runtime login. Configure email sign-in and password recovery using the [web auth setup guide](../../apps/web/README.md). [Database connection modes and TLS](https://supabase.com/docs/guides/database/connecting-to-postgres) · [Supabase API keys](https://supabase.com/docs/guides/getting-started/api-keys) · [Supabase user verification](https://supabase.com/docs/reference/javascript/auth-getuser)

## Run locally

From `services/api`, set `MIGRATION_DATABASE_URL` in a trusted shell. Apply the schema, then run the runtime grant script and optionally load the reviewed pilot catalog. Re-run the grant script after upgrading a database. It prompts for a password on first-time runtime role creation.

The Rust API needs both the [pilot schema](../../db/migrations/0001_pilot.sql) and the [Rust API schema](../../db/migrations/0002_rust_api.sql). These migrations support the deterministic flows with the worker disabled. See the [review fixes](../../docs/api-database-gaps.md) and [deferred work](../../docs/deferred-api-database-work.md).

```sh
cargo run --locked -- migrate
psql "$MIGRATION_DATABASE_URL" -v ON_ERROR_STOP=1 -f ../../db/setup-runtime.sql
psql "$MIGRATION_DATABASE_URL" -v ON_ERROR_STOP=1 -f ../../db/seeds/pilot_catalog.sql
```

Copy [.env.example](.env.example) to `.env` and fill in the runtime settings. Start the API with `cargo run --locked`. `GET /healthz` checks the HTTP process and `GET /readyz` checks that the runtime role can access the catalog, role, and extraction tables. Browser routes live under `/v1` and expect `Authorization: Bearer <Supabase access token>`. Use a same-origin proxy for the Next.js browser calls.

The app schema is `zenv`. Keep it out of Supabase’s exposed Data API schemas. SQLx migration history lives in `zenv_migrations`. The runtime role can maintain candidate records and append shared evidence through the live lookup and ingestion paths. The app filters, validates, and scopes records before exposing them to an authenticated client.

## Try the pilot API

The [pilot request fields](../../docs/api-contracts.md#implemented-pilot) show the minimum request bodies. To get seeded matches, confirm a project with relevant tags such as `background jobs`, `retries`, or `webhook delivery`, and explicitly enable exploratory outreach. A contact lookup checks reviewed public routes already in the catalog. When it returns a miss, the user can provide a work address and request a draft.

### Profile extraction and role matching

- `POST /v1/profile/extractions` accepts JSON with `resume_text`, optional `portfolio_url`, up to three `repository_urls` or `repository_ids`, and optional typed `preferences`. For a PDF, send multipart form data with `resume_pdf` and an optional `input` JSON part. The API extracts text in memory from PDFs up to 3 MiB and 15 pages.
- For selected GitHub App repositories, `repository_files` can map each opaque repository ID to up to two documentation or manifest paths. `GET /v1/profile` returns the private preview. Send `expected_source_revision` and `approved_excerpt_ids` to the approval endpoint. Accepted proposals use `proposal_id` on a claim and `expected_source_revision` on the profile version request.
- The `open_roles` list includes the main listing, extra listings, and eligibility based on the available posting evidence. For an application note, send a recipient with `type: official_application` and the `role_id` from `selected_role`. Work countries and authorizations are used as eligibility constraints. Use consistent normalized country codes such as `in` and `us` in catalog records and preferences.
- If a catalog search has a gap and a provider is configured, Rust can query LangSearch and then Tavily. Before adding a startup, it checks an official page and a reciprocal GitHub organization link. Direct public contact lookup can be enabled with `LIVE_CONTACT_LOOKUP=true`.

### Worker and scheduler

- Send the worker bearer token and an `X-Worker-ID` to claim and operate jobs. Supported kinds are `profile_extraction`, `match_rerank`, and `catalog_refresh`. Heartbeat, step, and finish requests carry the current `lease_id`. The profile worker receives technical concepts and opaque IDs. The GitHub reader capabilities return prepared excerpts from approved sources.
- Reserve Bedrock units using the `reserve` step. A successful extraction finish provides scoped proposals and `actual_units`. Reranking is opt-in through `KIMI_RERANK_ENABLED` and supports the three bounded score adjustments. Turn it on after the ranking evaluation in the project docs.
- The scheduler has its own bearer token. Its queue request takes `day` in UTC as YYYY-MM-DD. The Rust catalog refresh currently scans employer-linked Lever boards registered as `lever_board` in `source_identities`. Two complete successful scans missing a role can close it. Greenhouse, Ashby, YC-OSS, Product Hunt, Hunter, and model-assisted outreach are future adapters.
- For a private GitHub connection, configure the read-only GitHub App and install it on the selected repositories. The browser must start the connection and receive the callback on the same HTTPS host. The OAuth state cookie and one-time database state bind the callback to the candidate. Register `/webhooks/github` with the app to receive access-change events.

### Verification

The end-to-end smoke test expects a disposable Postgres database with the schema and seed above. Point it to the runtime role. The test uses a local Supabase Auth stand-in. To also check worker capabilities, configure disposable worker and scheduler tokens and a positive Bedrock budget before running it. With `PILOT_TEST_ADMIN_DATABASE_URL` pointing to the disposable database, the test inserts example roles and verifies eligibility and application notes.

```sh
PILOT_TEST_DATABASE_URL="$DATABASE_URL" cargo test --locked pilot_flow -- --ignored
```

#### Repeatable pilot suite

Run these from `services/api` with Python 3, Docker, and Cargo. The runner creates a disposable PostgreSQL 17 container, applies the migrations and catalog seed, tests through the `zenv_api` role, and removes the container when it exits. Test profiles, provider usage, and drafts stay in the disposable database.

```sh
python3 tests/run_pilot.py
python3 tests/run_pilot.py --live-search
python3 tests/run_pilot.py --github
python3 tests/run_pilot.py --real-login --live-search
```

- The default run exercises the seeded flow with a local Auth stand-in, including owner scoping, revisions, idempotency, contact lookup, editable drafts, role eligibility, application notes, and simulated worker and scheduler jobs. It verifies zero search requests when the catalog has five usable cards or the user opts out. It also checks that seeded results remain available when both search budgets are exhausted.
- `--real-login` uses `SUPABASE_URL` and `SUPABASE_PUBLISHABLE_KEY` from `services/api/.env` or the current environment. Use an existing confirmed test account. The runner prompts locally with a hidden password input. A noninteractive run can supply `PILOT_TEST_EMAIL` and `PILOT_TEST_PASSWORD` in its environment. The session is validated by Rust when reading the profile before testing matches, contact lookup, and the editable draft.
- `--live-search` uses `LANGSEARCH_API_KEY` and `TAVILY_API_KEY` from the same configuration. The runner sets test-specific budgets of one request per provider and checks the per-run usage records. It exercises LangSearch first, then Tavily when LangSearch's test budget is unavailable. A provider can pass with zero new companies if it returns a successful search response. Jina Reader can run if an eligible page needs it. Its optional `JINA_READER_KEY` enables authenticated access, and Reader availability is outside the required assertions.
- `--github` uses the GitHub App settings from `.env` or the current environment. It checks the signed-in connection request, exact redirect URI, secure state cookie, callback without authorization, and GitHub's response to the authorization request. Completing authorization and listing the installed repositories requires browser consent on the configured HTTPS origin.
