# Deferred API and database work

## AI workflow integration

- Connect the Python worker and exercise model-backed extraction, lease recovery, budget reservations, and rejection of stale outputs with a real workflow.
- Evaluate Kimi reranking against the deterministic baseline before enabling it. Add model-assisted drafts after the template path and evidence checks pass the evaluation gate.

## Later API and catalog work

- Normalize explicit role geography, work authorization, timezone, and relocation clauses from verified posting evidence. Keep unclear requirements marked **Check eligibility**. Add recorded provider fixtures before enabling independent live verification.
- Allow application notes for secondary roles once each secondary match stores and validates its own company and work evidence. A result whose primary listing has closed currently needs a fresh search.
- Add owner-scoped bookmark operations when the client supports saving companies. The table and uniqueness constraint already exist.
- Complete private GitHub revocation before its rollout. Prevent pending callbacks from recreating a disconnected connection, and label unavailable private work evidence on existing drafts.
- Make scheduled catalog publication and job completion atomic before enabling automatic refresh. Add later feed and contact adapters when their milestone starts.
- Expand the curated baseline vocabulary and test it against reviewed examples, including partial matches, synonyms, and weak evidence. Test signed-in Supabase Auth, recovery, and the live discovery providers in the configured pilot environment.
