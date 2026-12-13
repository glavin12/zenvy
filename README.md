# Zenv

Zenv helps students and early-career job seekers find startups worth contacting directly. Verified open roles appear in a secondary section. Candidates confirm examples of their work and receive matches with links to the evidence. Start with a personal test using a seeded catalog, then invite a small group of friends using résumés and optional public GitHub projects.

## Implementation docs

| Document | What it specifies |
| --- | --- |
| [Product specification](docs/product.md) | MVP scope, screens, candidate journey, and what makes a match actionable |
| [Architecture](docs/architecture.md) | Service boundaries, scheduled work, and how information flows |
| [Discovery and ranking](docs/discovery-and-ranking.md) | Catalog-first search, new company discovery, evidence checks, eligibility, scoring, and Kimi reranking |
| [AI workflows](docs/ai-workflows.md) | Candidate evidence, saved preferences, company discovery, contact lookup, drafting, and LangGraph orchestration |
| [Data model](docs/data-model.md) | Postgres records, invariants, indexes, and private data boundaries |
| [API contracts](docs/api-contracts.md) | Proposed browser and worker endpoints, job states, and error behavior |
| [Deployment and operations](docs/deployment.md) | Private deployment layout, configuration, schedules, credits, and recovery |
| [Implementation plan](docs/implementation-plan.md) | Build sequence and acceptance gates for the first pilot |
| [Evaluation](docs/evaluation.md) | Benchmark fixtures, measures, and comparison of rules with Kimi reranking |

## Stack

| Layer | Choice |
| --- | --- |
| Website | Next.js App Router and TypeScript, with email and password through Supabase Auth |
| API and persistence | Rust, Axum, SQLx, and Supabase Postgres |
| AI and workflow execution | Python LangGraph worker and Kimi K3.1 Pro via Amazon Bedrock |
| Discovery | Shared Postgres catalog first, LangSearch for live discovery, Tavily Basic for remaining gaps, and Jina Reader for page extraction when needed |
| Outreach | Editable draft, user sends from Gmail, manual send and reply tracking, in-app follow-up reminders |

Start with the [implementation plan](docs/implementation-plan.md) for the application build.

The [web auth setup guide](apps/web/README.md) covers email sign-in and password recovery. The [Rust API setup guide](services/api/README.md) covers Supabase credentials, migrations, the seeded catalog, and the pilot smoke test.
