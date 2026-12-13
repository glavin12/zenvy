# Implementation plan

Build the cold-outreach flow with a small, verified catalog before adding live discovery or automation. The first test uses a backend internship profile. The [architecture](architecture.md) defines responsibilities and the [API contracts](api-contracts.md) describe the intended interfaces.

| Milestone | Build | Acceptance gate |
| --- | --- | --- |
| 1. Seeded end-to-end flow | Add email and password sign-in and password recovery through Supabase, the Rust-side allowlist, Postgres migrations, and manually confirmed work examples. Seed verified startups, run basic matching, look up public contacts when requested, and offer a two-fact editable template. | The developer can confirm a backend internship profile, click **Find matches**, see cold-outreach companies with evidence, select one, and request a draft. Each startup has one main card. A contact miss preserves the company link and explanation. Private data stays owner-scoped. |
| 2. Candidate onboarding | Add résumé upload or paste, public GitHub selection, portfolio entry, profile review, and saved preferences. Add sanitized extraction with Kimi after the manual flow works. | A candidate can confirm, edit, or omit evidence. Saved preferences persist and one-off requests stay within the run. The model receives only sanitized selected evidence. |
| 3. Live company discovery | Add catalog-first search, LangSearch discovery, Tavily Basic fallback, and Jina Reader extraction for known pages when needed. Add evidence verification and provider budgets. | A first search with enough catalog matches makes zero web search calls. A verified company discovered for one user is available to another with an independently computed fit. Domain duplicates share one company record. Provider failures preserve available catalog results. |
| 4. Open roles and drafting | Show sourced application links and last checked dates. Offer a short form note on request or use Gmail for an email draft. Add model-assisted drafting after the template. | The application link works from the card. Draft text is generated on request, and every factual claim traces to evidence. Automated listing rechecks are deferred. |
| 5. Private friends pilot | Add manual send and reply tracking, due reminders, recovery controls, and private deployment. Use résumés and optional public repos. | Opening Gmail preserves draft state. Repeated manual events keep one reminder. Provider failure and usage exhaustion leave the core flow usable. The developer completes the journey before inviting friends. |

Private GitHub access, Hunter, scheduled feed imports, and automatic job rechecks can follow the first pilot. Add Kimi reranking after the simple ranking works and apply the [evaluation gate](evaluation.md#compare-reranking-with-the-baseline) before making it a default.

## Proposed implementation order within a milestone

1. Define the database state and constraints, then expose the smallest UI path that exercises them.
2. Test the normal entry point with representative evidence and one important failure case.
3. Add the provider integration only after the seeded path works. Capture the source status and enough metadata to debug failures without exposing prompts or private documents.
4. Re-run the prior milestone’s end-to-end flow after changing a shared piece such as identity resolution, profile versioning, or job leases.

## Pilot launch checklist

- [ ] A résumé and an optional public project can produce a reviewed profile, relevant startups, and one editable outreach email.
- [ ] The website shows cold outreach and available open roles in separate sections, including the appropriate contact or application action.
- [ ] All displayed company, role, location, and contact claims include an attributable source or an explicit unknown status.
- [ ] Temporary files clear on expiry, private data is owner-scoped, and deletion removes the candidate’s private records.
- [ ] Source scans, per-run limits, retries, storage usage, and credit burn can be inspected. The private environment can continue from a quota or worker failure.
- [ ] Check [deployment and operations](deployment.md) and log the selected host and approved usage budgets before sharing the private URL.

## Confirmed search decisions

- **Result count.** Show up to five distinct startups in **Cold outreach**. Count **Open roles** separately and keep one main card per startup.
- **When to use web search.** Use zero external search calls when the catalog has enough usable matches, including on the first run. Search externally to fill a gap or when the user chooses **Find more startups**.
- **Provider order.** Use LangSearch for live discovery and Tavily Basic when there is still a gap or LangSearch is unavailable. Use Jina Reader for a known public page when direct fetching yields too little text.
