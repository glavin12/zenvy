# Deployment and operations

The first deployment is private for the developer, then allowlisted friends. Keep the Next.js frontend, Rust API, and Python worker independently runnable. Use Supabase Free for Postgres and Amazon Bedrock for model inference. Select an app host that can run the three processes and a scheduler within the available budget. A single Linux host you can already use, behind one HTTPS entry point, fits this layout. The same processes can later run on separate hosts.

| Service | Deployment responsibility | Server-side configuration |
| --- | --- | --- |
| Next.js | Browser app and same-origin API forwarding or API base URL | Supabase Auth URL and public client key, Rust API address, public site URL |
| Rust API | HTTP endpoints, provider adapters, Postgres access, and durable job queue | Runtime database URL, Supabase Auth verification settings, server-side provider credentials and budgets, and internal service credentials. Configure GitHub App, Hunter, and feed credentials when enabling their features. |
| LangGraph worker | Poll job queue and invoke Kimi | Rust internal API address, worker credential, AWS region and role or short-lived credentials, Bedrock inference profile, model and prompt versions |
| Scheduler | One daily enqueue call over a trusted connection | Private Rust enqueue endpoint, scheduler credential, schedule and timezone |
| Supabase | Managed Postgres and optional Auth | Separate runtime and migration roles. For an IPv4-only API host use the session pooler with TLS. Apply migrations from a trusted context. |

Use email and password through Supabase Auth for the developer and the friends pilot. Rust verifies the session and checks the confirmed email against the pilot allowlist. Supabase sends password reset email, and Gmail remains a manual handoff for outreach. [Zenv web auth setup](../apps/web/README.md) · [Supabase password-based auth](https://supabase.com/docs/guides/auth/passwords)

## GitHub App configuration for later private-repo support

- Register a GitHub App with the Rust callback URL and the minimal repository permissions in [GitHub repository tools](ai-workflows.md#github-repository-tools). Enable installation across accounts when allowlisted friends need to connect their own repositories.
- Bind authorization state to the signed-in Zenv session, verify it once at callback, and store expiring user and refresh credentials encrypted on the Rust side. Rotate refreshed credentials atomically. Treat authorization loss as a reconnect case. Handle provider rate limiting as a retryable failure.
- Process verified, signed GitHub installation and repository-access change notifications to invalidate affected private evidence promptly. Check access again at use time so missed notifications cannot authorize a later job. Set the webhook secret on Rust only.

[GitHub App registration](https://docs.github.com/en/apps/creating-github-apps/registering-a-github-app/registering-a-github-app) · [GitHub user access tokens](https://docs.github.com/en/apps/creating-github-apps/authenticating-with-a-github-app/generating-a-user-access-token-for-a-github-app) · [GitHub webhook events](https://docs.github.com/en/webhooks/webhook-events-and-payloads)

## Bedrock configuration

- Start with **Kimi K3.1 Pro – Highspeed** on Bedrock. For India geographic inference, AWS lists `in.moonshotai.kimi-k3.1` from Mumbai or Hyderabad. Configure the chosen AWS region and profile together. Use the Bedrock OpenAI-compatible Responses API from the LangGraph worker, following AWS’s compatibility guidance for this model. Validate the structured response against the step schema.
- Keep invocation permissions scoped to the model and inference profile. Test model access and pseudonymous payloads with synthetic input before using real candidate excerpts. Confirm that the specific AWS credit covers third-party Kimi usage and check its expiry. Candidate data in model inputs follows the configured Bedrock data handling mode.
- Record model ID, prompt version, token usage, elapsed time, and safe error category. Disable prompt and raw input logging for the pilot. Enable no tools on model requests.

[Kimi Bedrock model card, routes, and pricing](https://docs.aws.amazon.com/bedrock/latest/userguide/model-card-moonshot-ai-kimi-k3-1-highspeed.html) · [AWS credits](https://docs.aws.amazon.com/awsaccountbilling/latest/aboutv2/useconsolidatedbilling-credits.html) · [Bedrock data handling](https://docs.aws.amazon.com/bedrock/latest/userguide/data-retention.html)

## Limits and credits

| Service | Published limit or example | Pilot control |
| --- | --- | --- |
| LangSearch | New accounts start at 5 requests per second and have per-minute and daily token limits. | Track the dashboard allowance. Request small result sets and snippets. [LangSearch plan and usage](https://docs.langsearch.com/limits/api-limits) |
| Tavily Researcher | 1,000 credits per month. Basic Search uses one credit. | Start with a proposed 900-credit app cap and one Basic query when the [discovery flow](discovery-and-ranking.md#search-the-catalog-before-calling-web-providers) still has a gap. Keep pay-as-you-go off for the pilot. [Tavily pricing](https://docs.tavily.com/documentation/api-credits) |
| Jina Reader | 20 requests per minute without a key, per IP. | Read a known public URL when direct extraction yields too little text. Budget these calls separately from web search. [Jina rate limits](https://jina.ai/en-US/api-dashboard/rate-limit/) |
| Product Hunt | GraphQL limit of 6,250 complexity points per 15 minutes. | Request only needed fields, use small pages, and respect rate-limit response headers. [Product Hunt limits](https://www.producthunt.com/v2/docs/rate_limits/headers) |
| Bedrock | India Standard pricing example is USD 4.40 per million input tokens and USD 22 per million output tokens. A call with 6,000 input and 1,000 billable output tokens is about USD 0.048 before credits. | Limit batch size and tokens by workflow. Start with a proposed USD 10/month gross app cap, below the verified available credit. Count reservations across concurrent workers. Use app-side cutoffs as AWS billing alerts can lag. [Kimi pricing](https://docs.aws.amazon.com/bedrock/latest/userguide/model-card-moonshot-ai-kimi-k3-1-highspeed.html#model-card-moonshot-ai-kimi-k3-1-highspeed-pricing) · [AWS budget behavior](https://docs.aws.amazon.com/cost-management/latest/userguide/bcm-lite-view-budget.html) |
| Hunter, later contact fallback | Free account lists 50 shared credits per month. | Revisit after testing public contact lookup. [Hunter free plan](https://help.hunter.io/en/articles/11060999-what-s-included-in-hunter-s-free-plan) |
| Supabase Free | 500 MB database and 5 GB egress per month. Free projects pause after a week of inactivity. | Keep short evidence excerpts and indexes. Export periodic backups, monitor usage, and include resume-from-pause in the operator runbook. [Supabase pricing](https://supabase.com/pricing) |

Defaults and the cost example above are planning inputs. The AWS credit program, available balances, plan terms, and app hosting costs must be checked for the deployment account.

## Provider credential fallback

Support an ordered list of server-side credentials for each provider. If a credential is rejected, try the next authorized credential. For a temporary network or server failure, allow a single bounded retry with a backup credential when the provider has supplied no wait instruction. Apply rate and quota limits as returned, including any retry timing. If live search is unavailable, use the next available provider in the search sequence or return the verified matches already available. Record the provider, status, and attempt count with credentials omitted.

## Launch and recovery

1. Apply database migrations, configure sign-in and namespaced service credentials, then run Rust, the worker, and Next.js against the private environment. Use localhost and the manual refresh path for the first end-to-end check.
2. Seed a small catalog and check application health, database read/write, job claim and completion, provider usage reporting, and fallback rendering.
3. When scheduled imports are added, start at 08:30 India time (03:00 UTC). Record the last successful scheduled day, reconcile missed runs, and validate duplicate triggers.
4. Allowlist the next pilot users. On a failed provider or exhausted quota, serve the last verified facts with freshness, allow official company URLs, and offer the deterministic draft template when the necessary facts exist.
5. When recovering a worker or database, resume expired jobs and compare latest known source cursors. Review queue age, extraction errors, catalog freshness, live claims nearing expiry, and upcoming credit expiration.

See [implementation acceptance criteria](implementation-plan.md) before enabling the pilot.
