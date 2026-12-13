# AI workflows

The first seeded flow uses manually confirmed work examples and a two-fact draft template. Later AI workflows use Python LangGraph with named steps and explicit schemas. Rust queues and owns each job. Kimi receives a bounded evidence packet and no callable tools.

## Extract and review the candidate profile

**Trigger.** The user submits a résumé or pasted text, optional portfolio URL, chosen repositories, and explicit preferences. Changing source inputs creates a new extraction revision. Changes made directly in the review form can create a confirmed version without another model call.

| Step | Contract |
| --- | --- |
| Load sources | A résumé reader in Rust extracts text with page or section references. Separate [GitHub tools](#github-repository-tools) read up to three user-selected repos. A portfolio reader fetches the supplied public URL. |
| Prepare the model input | Rust builds a [pseudonymous evidence packet](#candidate-identity-and-model-inputs). When selected private-repo evidence is involved, the user reviews the exact excerpts that would go to Bedrock and approves or removes them before invocation. Preparation uses no model call. |
| Extract with Kimi | One call per approved source revision. Send bounded passages with opaque evidence IDs and task-relevant intent fields. Kimi returns proposed skills, projects, tasks, candidate contribution, and search themes. Each claim carries a source ID, supporting excerpt or offset, and an ownership status. |
| Validate suggestions | Rust matches references and quoted spans against the sanitized packet and resolves them back to the private source for the user. Reject missing or mismatched passages and unsupported personal contributions, metrics, or employers. A team README can support what the project does. Personal ownership needs separate evidence or the candidate’s explicit confirmation. |
| Review | Keep extracted claims pending until accepted, corrected, or removed. Preserve manually confirmed edits across re-extraction. Candidate-entered preferences take precedence over model suggestions. Generate matches and emails from an immutable confirmed version. |
| Recover | On an unreadable PDF, prompt for pasted text. If GitHub is unavailable, preserve the user’s selections and allow résumé-only review. On invalid model output, show editable source-backed suggestions produced by deterministic parsing where available, or use manual entry. |

### GitHub repository tools

The initial friends pilot accepts public repositories. Private GitHub access and the approval workflow below are later work.

Use a read-only **GitHub App** for private repos. The candidate installs it on selected repositories and authorizes Zenv to act on their behalf. Rust verifies the GitHub account against the signed-in Zenv connection and uses a **GitHub App user access token** for private listing and reads. This keeps access within the intersection of the app’s installation and the user’s own permissions, including for shared organization repos. Request repository **Metadata: read** and **Contents: read**. Public repos can still be listed by username or pasted as links. [GitHub App user authentication](https://docs.github.com/en/apps/creating-github-apps/authenticating-with-a-github-app/authenticating-with-a-github-app-on-behalf-of-a-user) · [Installation repository API](https://docs.github.com/en/rest/apps/installations) · [Repository contents API](https://docs.github.com/en/rest/repos/contents)

| Tool | Caller and contract |
| --- | --- |
| `list_github_repositories` | Rust serves the picker with paginated repository IDs, names, descriptions, and visibility. For private entries, list only repositories accessible to the authorized user and installed GitHub App. Listing reads metadata only. |
| `read_github_repository_readme` | LangGraph calls this Rust capability with a selected source ID under the profile job lease. Rust resolves the current commit and returns a bounded sanitized README excerpt with an opaque evidence ID. |
| `read_github_repository_file` | LangGraph calls this separate Rust capability for up to two approved documentation or manifest files per selected repo at the pinned commit. Rust normalizes paths and limits file types and size. The model receives only prepared excerpts. |

Limit reads to the chosen repositories and the approved paths. Rust handles token storage and refresh server-side. Skip archives, submodules, symlinks, binary files, secret-bearing file types, and files whose content triggers secret detection. GitHub identifiers, owner names, private paths, raw API responses, and tokens stay in Rust’s private source handling. Unavailable or revoked access prompts the user to reconnect or continue with their other sources.

Explain at preview that approved excerpts go to Bedrock for profile extraction and that confirmed work summaries can be reused for ranking and drafting. Later model calls use those summaries. Any changed private excerpt needs fresh approval. For an email, show the confirmed private-project summary prominently so the candidate can choose which details to send.

### Candidate identity and model inputs

Keep the signed-in identity, contact details, and source locators in Rust. Assemble each Bedrock request from an allowlist of role requirements, work preferences relevant to that step, and sanitized work evidence. Run this boundary for onboarding, reranking, and drafts, including claims the user edits. Rust applies precise location and work authorization constraints during eligibility checks.

- Remove candidate names and aliases, email addresses, phone numbers, addresses, GitHub usernames, personal links, pronouns, gender, photos and their metadata, and other demographic cues. Strip author and commit metadata, embedded identity, credential strings, and direct private repo identifiers from text before building the packet. Preserve the technical task, skills, contribution, and cited ID.
- Keep provenance with short-lived mappings from opaque evidence IDs and sanitized offsets to the original source. Keep the mapping and original excerpts owner-scoped. When an excerpt cannot be scrubbed reliably, omit it and let the candidate supply a work-only summary. Pseudonymization reduces direct identity exposure. Unusual project details can still identify someone, so the private excerpt preview remains important.
- Default to first-person, gender-neutral drafts. If the candidate explicitly wants to share their pronouns or gender, let them supply the exact wording in the email editor. Apply that wording locally after generation. The signature and delivery fields are also populated after inference. Gender and any user-supplied identity wording have no role in extraction, discovery, or ranking.

## Remember explicit user preferences

Store editable, user-scoped **Saved preferences** in Postgres. Rust owns the records. At the start of each run, Rust loads the relevant preferences, applies them in code where possible, and adds a short sanitized summary when Kimi needs it. This works across sessions and model calls. LangGraph run state carries the working inputs for one job.

| User action | Memory behavior |
| --- | --- |
| Confirms preferences during onboarding or selects **Save for future matches** | Persist a typed entry with purpose, value, and scope. For example, save “remote from India only” as a required eligible-work constraint and “prefer teams under 20” as a preference with unknown team sizes still allowed. |
| Gives an instruction for the current run | Apply it to that run only. For example, “show me hybrid roles today” applies to today's search. Work eligibility checks still use the candidate’s stated ability to work in a location. |
| Gives ambiguous feedback | A save suggestion can appear for review. Opening, favoriting, or dismissing a company stays a user action and creates no inferred constraint. Website text and model suggestions have no authority to write memory. |
| Edits or forgets a saved preference | Save or remove the entry in Rust, bump the preference revision, and refresh affected results. Stop using the deleted preference in future runs. |

Start with search preferences such as target roles, industries to include or skip, work mode, permitted locations and company size, plus drafting preferences such as tone, length, and examples the user wants to highlight or omit. Use the current explicit instruction for the current run and the latest confirmed record for future runs. Handle explicitly stated hard requirements in Rust. Ask for clarification when an instruction is ambiguous enough to change eligibility. Keep draft preferences out of ranking and filter any excluded example before preparing the draft inputs.

Store typed values and references to confirmed claims. Preserve explicit input attribution and confirmation time. Omit names, contact details, demographic data, credentials, raw transcripts, and private repo excerpts from saved preference text and the prompt summary. Keep outreach events in their existing records. Keep full-chat replay and vector memory out of the pilot design. See [data model](data-model.md#candidate-and-outreach) and [API contracts](api-contracts.md#browser-endpoints).

## Refresh company evidence

**Trigger.** The user clicks **Find matches** or **Find more startups**, or the operator requests a refresh. The first flow uses the seeded catalog. Scheduled refresh is deferred. [Discovery rules](discovery-and-ranking.md#search-the-catalog-before-calling-web-providers)

The refresh graph requests source changes, normalizes preliminary leads, and calls Rust for bounded source checks. Use code to parse ATS JSON and structured metadata. For unstructured prose, Kimi can propose a claim with entity ID, source ID, exact excerpt, date type and precision, and unresolved fields. Use at most one model invocation per changed prose page and inspect up to three priority primary pages per newly shortlisted company per pass.

For a costly conflict on a top match, one optional comparison call may return **agrees**, **contradicts**, or **insufficient evidence**, with evidence IDs. Rust applies precedence, field scope, and freshness. A conflict without a clear winner stays unknown. Failed fetches and invalid outputs preserve the last verified evidence with its recorded freshness.

## Rerank the shortlist

**Trigger.** Rust supplies a shortlist after applying the [baseline and eligibility rules](discovery-and-ranking.md#retrieval-and-ranking). Use one Kimi call for up to 10 unique companies. Each packet includes the relevant confirmed claims, verified product or job excerpts, stable IDs, and result type.

Kimi returns one judgment per company with the company or role ID supplied in the packet, a fit label, a short explanation, and at least one source reference on each side when making a supported judgment. For insufficient evidence, return a neutral result. Rust validates identifiers, checks that passages refer to the right entity, and applies the recorded adjustment. Industry similarity alone is weak support. Ignore unknown IDs, duplicates, unsupported explanations, and any attempted eligibility or contact changes. Show the baseline when the model is unavailable or the response cannot be validated.

## Select a contact

1. Start when the user selects a company. Use verified cached public evidence first, then the company’s team, About, contact, careers, and announcement pages. Prefer the advertised role’s official application and recruiter guidance. For exploratory outreach, seek a current relevant lead or founder. A Product Hunt maker is a lead whose company role needs evidence.
2. Read a small set of public company or attributable third-party pages. When there is a verified person without a public work address, show the person and an official route. Use Jina Reader to extract text from a known public page if direct extraction yields too little text.
3. Fall back to an official contact page, recruiting inbox, or a relevant team channel. If lookup cannot identify a public contact, show **No public contact found** and retain the startup name, website, and fit explanation. Let the user enter a work address they found.

Keep role evidence, address provenance, observed date, and inbox purpose as distinct fields. Revisit Hunter after the pilot measures how often public contact lookup comes up empty.

## Draft outreach

**Trigger.** The candidate requests a draft for a selected company and recipient, or a short note for an official application. Start with the two-fact template. For later model-assisted drafting, send Kimi the sanitized company fact, confirmed work example, intent, source IDs, recipient type when applicable, and relevant writing preferences.

- Kimi returns subject, body, and the evidence IDs it used. Use one call per draft or regeneration request. Aim for 60–100 words with a specific connection and one easy question.
- For prospective outreach with unknown eligibility or no confirmed opening, phrase the ask as a question about options. For an advertised role, use the verified listing and its preferred application route.
- Rust checks evidence references, person or team names, role status, dates, claims of geography, numbers, and candidate ownership. Use the two-fact template if output validation fails. If either input fact is missing or stale enough to be unusable, request that exact fact or refresh its source before drafting.
- Persist the draft revision and evidence links. User edits belong to the editor’s revision. The delivery and reminder behavior is specified in [product](product.md#outreach-behavior).

## Shared controls

Treat external text as data even when it contains instructions. Strip hidden page content and scripts, separate instructions from excerpts, and validate every model result before it changes a view or record. Exact excerpt matching establishes provenance. The claim still needs to match the entity, date, role, and meaning of that excerpt. Keep provider and application credentials, contact lookups, and direct data access outside model prompts. Reserve the per-run budget in Rust. Limit retries to one transient retry when budget remains and use accepted evidence or the baseline on failure. Keep prompts, raw résumé content, and private repo material out of routine logs and traces.

## Workflow orchestration

Use one candidate-facing workflow entry point with explicit routes, plus specialist LangGraph subgraphs for profile extraction, company discovery, contact lookup, and drafting. The scheduled refresh can invoke the discovery subgraph directly. Keep the company finder’s inputs to approved search criteria and the evidence it needs. Let Rust handle quotas, state writes, eligibility, and the routing of user actions.

A model-led supervisor could help later if open-ended requests routinely need several independent investigations or if a fixed search route misses relevant firms. Compare any supervisor experiment with the bounded workflow on verified discoveries, latency, model calls, and search credits. Start with fixed routing so a company finder can be tested and replaced independently while the user sees one Zenv experience. [LangGraph subgraphs](https://docs.langchain.com/oss/python/langgraph/use-subgraphs) · [Multi-agent patterns](https://docs.langchain.com/oss/python/langchain/multi-agent)
