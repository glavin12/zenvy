# Discovery and ranking

Build a searchable catalog of verified company facts, then retrieve and rank from that catalog for each confirmed candidate profile. Feed entries and search results can identify what to check. The evidence behind a displayed claim comes from the most relevant attributable source.

## Sources and refresh

| Source | Fields and retrieval behavior | Scope |
| --- | --- | --- |
| YC-OSS | YC ID, name and aliases, listed website, batch, tags, catalog location and status, hiring flag, snapshot or change identifier | Use all-company snapshot for bootstrap, daily changes for updates, and snapshot reconciliation after a gap. A catalog change or hiring flag queues a source check. YC-OSS is an unofficial mirror of YC directory data. Keep reuse terms under review for later distribution. [YC-OSS docs](https://github.com/yc-oss/api) · [YC terms](https://www.ycombinator.com/legal) |
| Product Hunt | Post ID and URL, product title, outbound website, maker references, featured and creation timestamps | Use token-authenticated read-only GraphQL and paginate overlapping date windows. Deduplicate by post ID. A featured timestamp indicates a Product Hunt appearance. Verify first launch and affiliation independently. The API documentation restricts commercial use by default. [API docs](https://api.producthunt.com/v2/docs) · [Post fields](https://api-v2-docs.producthunt.com/object/post/) |
| LangSearch | Titles, URLs, and snippets | First web search when the catalog has a gap or the user requests more startups. Start with a small result set and request snippets to conserve the account token allowance. [Usage limits](https://docs.langsearch.com/limits/api-limits) |
| Tavily | Titles, URLs, publication hints, and snippets | Use Basic Search when LangSearch is unavailable or too few new companies qualify. Keep raw responses scoped to the requesting user or operator. [Credits](https://docs.tavily.com/documentation/api-credits) · [Caching and retention](https://help.tavily.com/articles/1612400809-storing-caching-retaining-output) |
| Jina Reader | Text from a known public URL | Use it when a direct fetch yields too little usable text. Preserve the original source URL as evidence. [Reader and rate limits](https://jina.ai/en-US/api-dashboard/rate-limit/) |
| Company, investor, and accelerator sites | Identity, product capabilities, funding, dated releases, launch announcements, cohorts, named teams, current public contact routes | Prefer direct public access. Look at the official company page, named investor, accelerator announcement, or organization-owned release notes. Preserve the URL and the relevant evidence span. |
| Greenhouse, Lever, and Ashby | Employer-linked board and job identifiers, title, level, employment type, work mode, location text, role description, published or updated time when supplied, and application URL | Read public published listings. Start with Lever, then add Greenhouse and Ashby. Exclude Ashby entries with `isListed` false. Respect applicable board and employer terms. [Lever](https://github.com/lever/postings-api) · [Greenhouse](https://developers.greenhouse.io/job-board.html) · [Ashby](https://developers.ashbyhq.com/docs/public-job-posting-api) |
| Published work contacts and Hunter | Current affiliation, address provenance, source links, inbox purpose, mailbox verification and observation dates | The initial pilot uses public sources on request. Hunter is a later option. See [contact selection](ai-workflows.md#select-a-contact). |

Start with an operator-seeded catalog. Scheduled imports and automatic rechecks of job listings are later work. Show the official link and last checked date for any available listing.

## Search the catalog before calling web providers

1. **Retrieve from shared Postgres.** Search verified company, role, and event records using the current candidate’s confirmed profile and effective preferences. Reuse facts verified during previous users’ searches and scheduled imports. Apply the [ranking and eligibility rules](#retrieval-and-ranking) to decide whether the catalog has usable results for this candidate. Scores, eligibility, and match explanations are computed for the current user.
2. **Spend according to coverage.** Make zero web search calls when the catalog has enough usable matches, including on the first run. For a coverage gap or **Find more startups**, start with one LangSearch query. Use about eight results as the initial request size, then verify promising leads before deciding whether one Tavily Basic query is needed. See the [provider limits](deployment.md#limits-and-credits).
3. **Check novelty before enrichment.** Resolve result URL hosts against canonical domains, aliases, and source IDs. Prioritize genuinely new or unresolved companies. Skip repeat enrichment on known fresh domains. A match to an existing company can still queue verification of a distinct new role or event. Check aliases again after domain resolution so a renamed company uses its existing ID.
4. **Verify, save, and rerank.** Fetch the official site or another attributable public source. If direct extraction yields too little text, use Jina Reader for that known URL. Upsert the company, source identities, and independently verified evidence for future runs. Keep raw provider responses, private leads, and the current user’s results owner-scoped. Rerank the union of catalog and independently verified new matches. Preserve available catalog results if live discovery fails or reaches its budget.

For example, one user’s API testing search discovers and verifies a company that was absent from the catalog. A later candidate can see that company through Postgres and get a different fit explanation based on their own GitHub projects. Zenv spends any available discovery calls on gaps or on finding more companies in that sector. Track catalog-sourced matches, newly verified companies, and credits used per run to see how much reuse saves.

Use role, product vocabulary, and sector terms from the confirmed profile. Exclude raw résumé text, names, and private project details from search queries. For an API-tooling candidate, examples include:

| Goal | Example search | What to verify |
| --- | --- | --- |
| Funding | `"API testing" "we raised" seed developer tools` | Find the company or investor announcement and record the date the source actually supports. |
| First launch | `"API client" "launching today" open source` | Distinguish first public release from a new version or relaunch. |
| Bootstrapped teams | `"bootstrapped" "developer tools" API changelog` | Verify bootstrapping if it is stated, then find a meaningful recent change. Funding remains unknown when records are missing. |
| Cohort or growth | `"developer tools" "meet the cohort" accelerator` or `"observability" "first engineer" careers` | Verify the cohort on the accelerator site. Verify growth through an explicit statement or comparable successful board snapshots. |
| Role eligibility | `"<company>" careers "remote" "India" developer relations` | Read the individual posting and any applicable employer guidance. |

## Verification and freshness

1. Resolve the candidate domain from the source link and compare the final host with the company’s name and product. Confirm with a reciprocal link or a credible independent anchor such as a named investor’s portfolio or the organization’s official repo. Ignore tracking parameters for deduplication.
2. Use internal company IDs, normalized domains, source IDs, and dated aliases. A same-name result or shared hosting domain can require review. Keep verified rebrands attached to the prior company ID.
3. Deduplicate copies of one event by company, event type, version or round, and date window. Distinguish event, announcement, publication, update, first-seen, and last-checked timestamps. Unknown or ambiguous event dates earn no activity points. When date precision spans two bands, use the lower band.
4. Use the available role detail and explicitly applicable employer restrictions for eligibility. An observed explicit closure removes the role. Once automated scanning is added, two complete successful scans missing a role can retire it. A failed scan preserves the last successful record. An unresolved conflict stays unknown.
5. Store the publisher, original and final URL, relevant quote, field, fetch time, status, and evidence version. Preserve superseded evidence for explaining historical results. Keep active cards linked to current evidence. The [data model](data-model.md#catalog-and-evidence) defines the records.

## Retrieval and ranking

1. Query Postgres full-text search for up to 30 company hits, 30 role hits, and 20 relevant verified events. Union by company while preserving distinct roles. Start with curated role, sector, skill, and city aliases.
2. Apply hard role constraints in Rust. Exclude explicitly closed roles and confirmed conflicts in required level, employment type, work mode, country, authorization, relocation, or timezone. Label conditions with insufficient evidence **Check eligibility**. Evaluate roles individually. Headquarters and a generic remote label cannot establish country eligibility.
3. Require a verified company fact and a specific connection to a confirmed candidate work example for cold outreach. Unrelated advertised roles do not prevent a recommendation. Recent activity can improve ordering. For a startup with a suitable published role, keep the best role on the main card and link other relevant roles from it.
4. Start with simple evidence-backed ordering. When evaluating Kimi reranking, send up to 10 distinct companies and the referenced excerpts. Rust validates the returned IDs and applies **+8**, **0**, or **−8** within a result type. Rust owns eligibility and result grouping.
5. Show up to five distinct startups in **Cold outreach** and list **Open roles** separately. Give each startup one main card per run. When both paths apply, show the card under **Open roles**. Mark ambiguous role geography **Check eligibility**. Show fewer recommendations when evidence is weak.

| Feature | Initial rule |
| --- | --- |
| Demonstrated project overlap | 0 for generic overlap, 20 for adjacent work, 40 for the same problem and deliverable. Record both evidence IDs. |
| Target function | 0 for unsupported, 15 for adjacent documented work, 30 for a matching role or named function. |
| Demonstrated skills or tasks | 10 per distinct overlap, up to 20. Count synonyms once. |
| Sector preference | 10 when supported and preferred. If the candidate has no sector preference, omit this feature and rescale the other fit components to 100. |
| Activity | 100 within 30 days, 60 within 90, 25 within 180, 0 beyond that. Use the strongest verified substantive event. A live undated job gives an explanation for acting now. Its event recency stays unknown. |

The scoring experiment uses **0.8 × fit + 0.2 × activity** as its baseline. Missing contacts earn no penalty. Keep the baseline, adjustment, feature evidence, and rule version so a tester can explain a move in rank. Scope caches to the candidate and key reranking by confirmed profile version, effective search preferences, shortlist evidence versions, and model and prompt version.

See [evaluation](evaluation.md) for the held-out comparison and [AI workflows](ai-workflows.md#rerank-the-shortlist) for the reranker’s contract.
