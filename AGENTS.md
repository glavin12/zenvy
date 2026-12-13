# Zenv agent instructions

These rules apply throughout this repository. Use the current request, the project docs, and the local work log to pick up prior work.

## Start a session

1. Run `git status --short` and read the nearest `AGENTS.md` for the files you will touch. Preserve existing workspace changes and distinguish them from your edits.
2. Read today’s entry in `.local-work-log/` if it exists, then the latest earlier entry when resuming unfinished work. Confirm any recorded environment state before acting on it.
3. Read the contract for the change. Use the docs and existing code to resolve routine decisions. Ask before proceeding with any part that has a material scope or target ambiguity.

## Project context

- The current milestone is the seeded Rust API and PostgreSQL pilot. Keep it runnable with the AI worker disabled. Activate AI workflows only when requested. Start with the [implementation plan](docs/implementation-plan.md) and check [deferred work](docs/deferred-api-database-work.md) before taking on later milestones.
- For endpoint behavior, read the [API contracts](docs/api-contracts.md). For schema, ownership, and persistence changes, read the [data model](docs/data-model.md). For discovery, role eligibility, or ranking, read the [ranking rules](docs/discovery-and-ranking.md).
- For credentials, migrations, runtime grants, seeding, and smoke-test commands, use the [Rust API setup guide](services/api/README.md). For worker integration, read the [architecture](docs/architecture.md) and [AI workflow design](docs/ai-workflows.md).

## Make and verify changes

- Keep changes tied to the current milestone and reuse existing Rust handlers, SQLx queries, and fixtures. Preserve owner scoping, revision checks, idempotency, data integrity, and the API error contract. Update the relevant contract when behavior changes.
- Keep application tables private and use the dedicated runtime role for API queries. Keep secrets in local environment files or the deployment secret store. Omit secrets, tokens, raw candidate data, and full connection URLs from docs, logs, and tool output.
- Preserve the contents of applied SQLx migrations. Add a forward migration for schema changes. Inspect migration history before changing hosted Supabase. Apply only the approved migrations to the approved project. Treat role provisioning, seeding, Auth settings, and local connection changes as separate actions when approval covers migrations only.
- Verify Rust changes with `cargo fmt --check` and `cargo test --locked` from `services/api`. For API or schema behavior changes, also use the documented `pilot_flow` smoke test on disposable PostgreSQL with the dedicated runtime role. Record which checks ran, any skips, and the reason.

## End a session

Before your final reply on Zenv work, append a session entry to `.local-work-log/YYYY-MM-DD.md`. Use the session’s closing date and time in `Asia/Kolkata`. Read the clock near the end of the session with `TZ=Asia/Kolkata date '+%Y-%m-%d %H:%M:%S %Z (%z)'`. If there is no separate session-end event, use the time immediately before the final reply. Preserve earlier entries on the same day.

- Create the dated file if needed. Start each entry with the closing time, for example `## Session ended at 18:42:15 IST (+0530)`.
- Record the outcome, features added or removed, bugs fixed, and file paths created, modified, renamed, or deleted during the session. List checks and results, approved remote changes, and concrete pending work or blockers. Record the actual state even when work is interrupted or unfinished.
- Keep this folder local. Ensure `/.local-work-log/` is in the repository’s local exclude file from `git rev-parse --git-path info/exclude`. Confirm the dated file is ignored with `git check-ignore` and untracked with `git ls-files`. Never stage, commit, or publish daily logs.
