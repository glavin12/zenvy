# Rust API and database review fixes

The seeded pilot runs through Rust and PostgreSQL with the model worker disabled. The fixes below cover the current API and schema. See [deferred work](deferred-api-database-work.md) for the remaining acceptance work.

| Gap | Fix |
| --- | --- |
| The pilot schema alone could not run the current Rust API. | `0002_rust_api.sql` provides the shared schema for the Rust routes, deterministic extraction, and role matching. The SQL is unchanged from the migration previously named `0002_workflows.sql`. `/readyz` checks access to the catalog, roles, and extractions. Runtime grants apply in one transaction. |
| Saved preference changes left existing matches and contact lookups active. | The match and lookup routes check the current preference revision. A stale lookup is rejected even when the client reuses its idempotency key. Existing outreach remains available. |
| Generic tags could create weak recommendations. | Cold outreach requires a specific overlap with the confirmed work statement. Company and event retrieval uses bounded full-text shortlists. The pilot awards the highest project score only for a reviewed deliverable phrase found on both sides. |
| Previously saved role cards could show closed listings or stale evidence. | Match reads hide closed secondary listings and cards whose primary listing or evidence is no longer current. A fresh search can select a new primary role. |
| Live discovery counted published companies toward the result target even when none qualified. | Provider fallback counts newly eligible cold-outreach matches after applying the current profile and preferences. Discovered facts are still reusable in the shared catalog. |

The disposable PostgreSQL smoke test uses the dedicated runtime role, fixture roles, a local Auth stand-in, and no worker. Hosted migration approval covers the schema only. Runtime login provisioning, the reviewed catalog seed, and local connection settings are separate setup steps.
