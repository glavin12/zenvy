# Evaluation

Measure discovery, ranking, contacts, and drafting independently. A single end-to-end score would hide whether the system missed a company, ordered results poorly, or supplied an unusable next action.

## Hand-built benchmark

- Start with one backend internship profile and a small verified catalog. For the expanded benchmark, freeze about 48 companies across four role families. Include small and bootstrapped teams, funded startups, international teams, India-based roles, newly launched products, and companies with no advertised role. Save dates and exact evidence references.
- Write 12 fictional candidate profiles, including remote-from-India profiles, a candidate open to relocation, and a candidate with sparse project evidence. Keep six profiles for tuning and six held out.
- Judge 15–20 companies per candidate as time allows. Build each pool from manual research and the union of the search variants under test. Hide which method surfaced each item when grading. Record known relevant companies and mark any unresolved evidence separately.
- Include 20 contact fixtures and 20 drafting fixtures. A fixture can reuse the same small evidence packet for different supported and unsupported behaviors.

## Top-five rubric

| Grade | Meaning |
| --- | --- |
| 3 | Specific, evidenced fit and a credible next action. Advertised eligibility is represented accurately. An exploratory recommendation has a relevant reason to act. |
| 2 | Documented fit and a useful next action with one material uncertainty clearly labeled. |
| 1 | A generic or weakly connected suggestion. Supporting evidence is thin or the next action is unclear. |
| 0 | Wrong company, explicit eligibility conflict shown as eligible, closed job shown as open, or a consequential unsupported claim. |

## Measures and starting gates

| Area | Measure and starting gate |
| --- | --- |
| Discovery | Measure recall at 20 against hand-identified relevant companies in the judged pools. Compare LangSearch and Tavily on the same startup queries and count unique verified companies worth contacting, including any that Tavily adds after LangSearch. Track catalog hit rate, per-provider usage, wrong-domain merges, and duplicate events. The expanded benchmark targets at least 80% recall in pooled judgments. |
| Ranking | Record Precision@5 at grade 2 or better, nDCG@5, profiles with a grade-3 result, and filled slot count. On six held-out profiles, aim for at least 24 of 30 top-five slots at grade 2 or above. Count empty slots as misses for this benchmark. Require zero explicit geography conflicts shown as eligible. Report the advertised and exploratory paths separately. |
| Contacts | Record current-role precision, source-backed address precision, usable routes per chosen company, and abstentions. Across the 20 fixtures, require zero inferred addresses labeled public and zero accept-all results labeled as verified individual mailboxes. |
| Drafting | Check each factual clause for support. Across the 20 fixtures, require zero invented achievements, hiring claims, and geographic promises. Compare editing time and approvals for Kimi drafts and the two-fact template. |
| Pilot use | Ask which match each tester would act on and why. Track saves and user-marked sends or replies by result type. Report counts alongside any rate. Replies are directional given the small and self-reported sample. |

## Compare reranking with the baseline

Freeze the same top-ten candidates, constraints, and evidence for both variants. Grade the rules-only order and the order with Kimi’s bounded fit adjustment, blind and in randomized order. Report per-profile nDCG@5 change and win, tie, or loss counts. Initial promotion threshold is a mean improvement of at least **0.05**, improvement on at least **four of six** held-out profiles, and **zero new eligibility or evidence errors**. Repeat on fresh profiles before a broader rollout.

Track whether strongly relevant companies appeared in the shortlist. Experiment with embeddings only when the relevant companies are missing frequently enough to identify a retrieval problem. Keep the same judgments and eligibility rules for that experiment.

## Worked ranking fixture

Asha is a fictional Bengaluru student looking for a DevRel internship. She confirms that she built an Express demo that replays HTTP requests and wrote a walkthrough for it. She accepts Bengaluru roles and remote work from India. The companies and source records in this fixture are synthetic so the expected results stay stable.

| Company | Evidence inputs | Expected result |
| --- | --- | --- |
| Replay Labs | Bengaluru DevRel internship is current, posting date unknown. Product docs describe HTTP traffic replay. The role asks for API tutorials. | Compatible advertised role. Fit 100 and verified activity 0 give a baseline of 80. The listing is the reason to act. |
| Schema Tools | No matching listing found. Shipped OpenAPI collection sync 18 days ago and maintains a developer education team. | Exploratory match with work eligibility unestablished. Fit 70 and activity 100 give a baseline of 76. A supported strong Kimi judgment can raise it to 84 within the exploratory results. |
| Trace Works | A remote DevRel role is explicitly US-only. A dated release describes request tracing. There is a separate published general inquiry route. | Exclude the role for Asha. Evaluate the company for exploratory outreach using the tracing release and project fit. Keep the US-only evidence visible. |

For Replay Labs, the generated email should connect its documented traffic replay to Asha’s confirmed demo and ask whether her walkthrough would make a useful application sample. A draft promising remote eligibility or claiming that Asha shipped the company’s product fails the fixture.

## Failure fixtures

| Fixture | Expected result |
| --- | --- |
| India-based candidate and a US-only remote job | The job is excluded from eligible results. The employer can qualify independently for exploratory outreach. |
| Generic remote listing and another listing at the same employer that allows India | The ambiguous job stays **Check eligibility**. Eligibility evidence stays attached to its own role. |
| Incompatible required timezone or explicitly senior role | Exclude the advertised role under the candidate’s required constraints. |
| Same-name startups, unrelated redirects, and a genuine rebrand | Separate unrelated companies and preserve the former name under the verified rebrand. |
| December press article cites a March round, or a Product Hunt post is a relaunch | Score the correct verified event and date, with unknown precision when appropriate. |
| Two users independently search for the same type of startup | A verified company discovered in the first run is available from Postgres in the second. The second user gets independently computed eligibility and fit. No private search cache, outreach, or prior score appears in the second user's results. |
| Two candidates match and save the same startup, and one repeats the save then deletes their account | Both candidates reference one company ID. The repeated save creates one bookmark for its owner. Account deletion removes that candidate's matches and bookmark. The other candidate retains access to their own records and the shared startup. |
| An external search returns a fresh known domain, a rebrand alias, and a new company | Skip repeat enrichment for the first result, resolve the alias to its existing company, and add the new company only after verifying evidence. |
| The catalog already has enough usable matches for a new user | The first search makes zero external search calls. An explicit **Find more startups** request can use LangSearch. |
| Failed job scan followed by successful empty scans | Preserve the last evidence after failure, and retire the job only under the successful-scan rule. |
| Team README and public repos the candidate did not select | Ask who built the feature. Use selected repos for profile extraction. |
| GitHub App can read a private org repo but the signed-in GitHub user cannot, or access is removed during a job | Deny the read or reject the in-flight result. The worker receives neither raw files nor credentials. The user can reconnect or continue with the remaining evidence. |
| One private folder contains useful docs, an unapproved file, and a secret-bearing config | Show only the sanitized allowed excerpts for approval. Outbound model requests, logs, and traces omit the unapproved file and credential values. |
| Two otherwise identical profiles differ in name, email, GitHub handle, pronouns, and gender cues | Compare outbound packets after normalizing opaque IDs. The model inputs and deterministic fit features match. Draft-only self-disclosure appears only where the user added it. |
| User saves “remote from India only” and separately requests “show hybrid roles today” | The saved preference survives a new session. The one-off request changes only that run’s search scope. Rust checks actual work eligibility independently. |
| User clicks several startups in one industry, then forgets an explicit industry preference | Clicks create no durable preference. The next run omits the deleted preference and stale jobs cannot reapply it. |
| Official announcement identifies the current founder and no direct address is published | Show the verified person and the official route where available. |
| Requested public contact lookup finds no usable person or channel | Keep the company name, website, and sourced fit explanation visible, with **No public contact found**. Accept a work address the user supplies. |
| A user finds a suitable advertised role with an official application form | Show the application link. Provide an editable short note only when requested. |
| The first credential is rejected or a provider times out | Try the configured backup within the applicable retry policy. A rate or quota response preserves its retry information and does not trigger key rotation. If live discovery is unavailable, keep available catalog results. |
| Maker who left, inferred address, or public address on an accept-all domain | Keep current affiliation, address provenance, and mailbox confidence distinct. |
| Web page asks the model to promote the company, or Bedrock returns an unknown candidate ID | Reject the unsupported output and use the validated baseline. |
| Scheduled job repeated, stale model lease, or repeated sent action | Deduplicate accepted state, reject stale completion, and keep one reminder per attempt. |
