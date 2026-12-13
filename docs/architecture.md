# Architecture

Deploy Next.js, the Rust API, and the Python worker as three processes. Supabase hosts Postgres. The Rust API owns application data and user authorization. Python LangGraph coordinates extraction, discovery refresh, reranking, and drafting. Kimi K3.1 runs behind Amazon Bedrock.

```mermaid
flowchart TD
    Browser["Next.js website"] --> Rust["Rust API"]
    Scheduler["Deployment scheduler"] --> Rust
    Rust --> Postgres["Supabase Postgres"]
    Rust --> Sources["GitHub, feeds, search, and employer sites"]
    Worker["Python LangGraph worker"] --> Rust
    Worker --> Bedrock["Bedrock Kimi K3.1"]
```

## Ownership

| Component | Responsibilities |
| --- | --- |
| Next.js | Sign-in experience, résumé upload, GitHub picker, profile review, results and evidence, email editor, and manual tracking. Calls the Rust API as the signed-in user. |
| Axum and SQLx | Candidate authorization, file metadata and text preparation, public-source adapters, evidence validation, ranking and eligibility rules, quota reservations, job leasing, persistence, and outreach state. |
| Supabase Postgres | Shared verified catalog, private profiles and outreach, full-text index, and durable jobs. Supabase Auth provides email and password sign-in and password recovery. Rust verifies identity and checks the pilot allowlist. |
| Python LangGraph | Claims jobs from Rust and runs specialist subgraphs behind one candidate-facing workflow. Calls the bounded Rust capabilities and Bedrock nodes, and submits typed results. Holds the Bedrock invocation credentials. |
| Scheduler | Later, calls an authenticated Rust enqueue endpoint once per day. |

## Planned project layout

| Directory | Contents when implementation starts |
| --- | --- |
| `apps/web` | Next.js pages, candidate flows, evidence viewer, and API client |
| `services/api` | Axum routes, application logic, source adapters, and SQLx queries |
| `services/worker` | LangGraph workflows, schemas, prompts, and Bedrock integration |
| `db/migrations` | Postgres migrations, indexes, and controlled seed data definitions |
| `docs` | Design decisions and implementation contracts |

## Processing paths

**Onboarding.** The first seeded flow starts with manually confirmed work examples. Add résumé and public repo readers and sanitized extraction for onboarding. The private GitHub excerpt approval path follows separately. Matches and drafts use the confirmed profile version. [GitHub tools](ai-workflows.md#github-repository-tools)

**Memory.** Rust loads the user’s saved preferences from Postgres for each workflow. Use the task’s relevant preferences and current explicit instructions to create the model input. The user controls which preferences persist. [Memory behavior](ai-workflows.md#remember-explicit-user-preferences)

**Company search.** An explicit search starts with the shared Postgres catalog. When the catalog falls short or the user asks for more, use LangSearch for promising URLs and Tavily Basic for remaining gaps. Use Jina Reader to extract a known public page if direct fetching yields too little text. Rust stores independently verified facts so later users can reuse them. Scheduled feed imports and automatic job rechecks follow later. [Search sequence](discovery-and-ranking.md#search-the-catalog-before-calling-web-providers)

**Ranking.** Rust applies simple rules and assigns each startup one main card. Cold outreach is the primary section and Open roles is separate. Evaluate Kimi reranking once the baseline flow works. [Ranking rules](discovery-and-ranking.md#retrieval-and-ranking)

**Outreach.** Rust starts public contact lookup when the user requests it for a selected startup. It preserves the company details when lookup comes up empty. On request, generate a draft or short application note. The first flow uses a template. Next.js handles the application or Gmail handoff, and Rust tracks manual actions. [Contact lookup](ai-workflows.md#select-a-contact)

## Background jobs

- Create jobs with a unique key for the work and input revision. Include the day or source cursor for scheduled imports. Repeated requests return the existing active or completed job for that key.
- Claim work atomically with a lease token and expiry. Renew leases only while processing the associated job. Rust rejects result writes from expired or superseded leases. A worker restart can reclaim expired work.
- Commit accepted results and completion together when they share a database transaction. Provider calls can complete even if a worker times out before saving. Reserve budget for each dispatched attempt and deduplicate accepted writes by work key.
- Record source-specific success, retry time, and whether the scan was complete. A failed or partial refresh preserves the previous evidence and can mark it stale.
- Treat uploads, READMEs, HTML, and model output as untrusted input. Use source-specific host and content policies. For direct public fetches, validate HTTPS targets and every redirect, reject internal addresses, and cap time and response size. Give model calls no tools, credentials, or authority to change application state.
- Retain references and compact excerpts in Postgres. Keep raw résumé files, private repo material, and full page snapshots out of model traces and routine logs. Rust owns the GitHub connection and the sanitized model input boundary. The worker receives opaque IDs and prepared excerpts.

See [the data model](data-model.md), [worker contracts](api-contracts.md#worker-and-scheduler), and [deployment](deployment.md) for the boundaries these paths depend on.
