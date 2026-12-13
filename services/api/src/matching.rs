use std::collections::{BTreeMap, BTreeSet};

use axum::{
    Extension, Json,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{FromRow, PgConnection};
use uuid::Uuid;

use crate::{
    AppState,
    auth::Identity,
    db::{self, Idempotency},
    error::{ApiError, Body, JsonResponse, Result},
    profile::{Preference, PreferenceValue, validate_preference},
};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RunInput {
    profile_version_id: Uuid,
    #[serde(default)]
    current_run_preferences: BTreeMap<String, Preference>,
    #[serde(default)]
    additional_discovery: bool,
}

#[derive(FromRow)]
struct ProductEvidence {
    company_id: Uuid,
    company_evidence_id: Uuid,
    work_evidence_id: Uuid,
    activity_event_id: Option<Uuid>,
    work_statement: String,
    company_proof: String,
    product_tags: Vec<String>,
    functions: Vec<String>,
    sector: Option<String>,
    claim_type: String,
    activity: i32,
    checked_at: DateTime<Utc>,
}

struct RankedEvidence {
    evidence: ProductEvidence,
    reason: String,
    features: Value,
    score: i32,
}

fn effective_preference<'a>(
    preferences: &'a BTreeMap<String, Preference>,
    key: &str,
) -> (&'a [String], bool) {
    match preferences.get(key) {
        Some(Preference {
            value: PreferenceValue::Tags(tags),
            required,
        }) => (tags, *required),
        _ => (&[], false),
    }
}

fn rank(
    rows: Vec<ProductEvidence>,
    preferences: &BTreeMap<String, Preference>,
) -> Vec<RankedEvidence> {
    let (target_functions, function_required) =
        effective_preference(preferences, "target_functions");
    let (sectors, sector_required) = effective_preference(preferences, "sectors");
    let mut ranked = Vec::new();
    for evidence in rows {
        let work_terms = crate::sources::work_tags(&evidence.work_statement);
        let company_terms = crate::sources::work_tags(&evidence.company_proof);
        let shared: Vec<_> = work_terms
            .iter()
            .filter(|tag| evidence.product_tags.contains(tag) || company_terms.contains(tag))
            .collect();
        if !shared.iter().any(|tag| {
            matches!(
                tag.as_str(),
                "api testing"
                    | "background jobs"
                    | "queues"
                    | "webhook delivery"
                    | "event processing"
                    | "observability"
                    | "infrastructure"
                    | "documentation"
                    | "security"
                    | "machine learning"
            )
        }) {
            continue;
        }
        let function_match = target_functions
            .iter()
            .any(|function| evidence.functions.contains(function));
        let sector_match = evidence
            .sector
            .as_ref()
            .is_some_and(|sector| sectors.contains(sector));
        if (function_required && !function_match) || (sector_required && !sector_match) {
            continue;
        }

        let work_text = evidence.work_statement.to_lowercase();
        let company_text = evidence.company_proof.to_lowercase();
        // shortcut: exact phrases cover the pilot deliverables, expand with reviewed ranking examples.
        let same_deliverable = [
            "background job queue",
            "webhook delivery service",
            "event processing pipeline",
        ]
        .iter()
        .any(|phrase| work_text.contains(*phrase) && company_text.contains(*phrase));
        let project_overlap = match (evidence.claim_type.as_str(), same_deliverable) {
            ("project", true) => 40,
            ("project", false) => 20,
            _ => 0,
        };
        let function_fit = if function_match {
            30
        } else if target_functions
            .iter()
            .any(|function| company_terms.contains(function))
        {
            15
        } else {
            0
        };
        let skill_fit = 10 * shared.len().min(2) as i32;
        let sector_fit = if sector_match { 10 } else { 0 };
        let fit = project_overlap + function_fit + skill_fit + sector_fit;
        let fit = if sectors.is_empty() {
            (fit * 100 + 45) / 90
        } else {
            fit
        };
        let score = (8 * fit + 2 * evidence.activity + 5) / 10;
        let explanation = shared
            .iter()
            .map(|tag| tag.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        ranked.push(RankedEvidence {
            features: json!({"overlap_tags": shared, "project_overlap": project_overlap,
                "target_function": function_fit, "skills": skill_fit, "sector": sector_fit,
                "fit": fit, "activity": evidence.activity}),
            reason: format!(
                "Your confirmed work and the company's documented product overlap in {explanation}."
            ),
            evidence,
            score,
        });
    }
    ranked.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| b.evidence.checked_at.cmp(&a.evidence.checked_at))
            .then_with(|| a.evidence.company_id.cmp(&b.evidence.company_id))
            .then_with(|| {
                a.evidence
                    .company_evidence_id
                    .cmp(&b.evidence.company_evidence_id)
            })
            .then_with(|| {
                a.evidence
                    .work_evidence_id
                    .cmp(&b.evidence.work_evidence_id)
            })
    });
    let mut companies = BTreeSet::new();
    ranked
        .into_iter()
        .filter(|item| companies.insert(item.evidence.company_id))
        .collect()
}

async fn catalog(
    db: &mut PgConnection,
    owner: Uuid,
    profile: Uuid,
) -> Result<Vec<ProductEvidence>> {
    Ok(sqlx::query_as(
        "WITH claims AS (
           SELECT c.claim_type, c.statement, c.tags, c.evidence_id FROM zenv.profile_claims c JOIN zenv.evidence e ON e.id=c.evidence_id
           WHERE c.candidate_id = $1 AND c.profile_id = $2 AND c.state IN ('accepted', 'edited')
             AND e.verification_state = 'verified'
         ), search AS (
           SELECT array_agg(tag) AS tags, websearch_to_tsquery('simple',
             coalesce(string_agg(chr(34) || replace(tag, chr(34), '') || chr(34), ' OR '), '')) AS terms
           FROM (SELECT DISTINCT unnest(tags) AS tag FROM claims) unique_tags
         ), products AS (
           SELECT e.id, e.company_id, e.source_attributes, e.fetched_at,
             e.claim || ' ' || e.excerpt AS company_proof,
             to_tsvector('simple', c.canonical_name || ' ' || e.claim || ' ' || e.excerpt) AS document
           FROM zenv.evidence e
           JOIN zenv.companies c ON c.id = e.company_id
           WHERE c.status = 'active' AND e.scope = 'public' AND e.field = 'product'
             AND e.verification_state = 'verified' AND e.permission_scope = 'catalog'
             AND e.final_url LIKE 'https://%'
             AND NOT EXISTS (SELECT FROM zenv.evidence newer WHERE newer.supersedes_id = e.id)
         ), company_hits AS (
           SELECT p.company_id FROM products p CROSS JOIN search
           WHERE p.document @@ search.terms OR p.source_attributes->'tags' ?| search.tags
           GROUP BY p.company_id
           ORDER BY max(ts_rank_cd(p.document, search.terms)) DESC, max(p.fetched_at) DESC, p.company_id LIMIT 30
         ), event_hits AS (
           SELECT ce.company_id FROM zenv.company_events ce JOIN zenv.evidence proof ON proof.id = ce.evidence_id
           CROSS JOIN search
           WHERE proof.scope = 'public' AND proof.permission_scope = 'catalog' AND proof.verification_state = 'verified'
             AND NOT EXISTS (SELECT FROM zenv.evidence newer WHERE newer.supersedes_id = proof.id)
             AND to_tsvector('simple', ce.event_type || ' ' || proof.claim || ' ' || proof.excerpt) @@ search.terms
           ORDER BY ts_rank_cd(to_tsvector('simple', ce.event_type || ' ' || proof.claim || ' ' || proof.excerpt), search.terms) DESC,
             proof.fetched_at DESC, ce.id LIMIT 20
         ), hits AS (
           SELECT company_id FROM company_hits UNION SELECT company_id FROM event_hits
         )
         SELECT s.company_id, s.id AS company_evidence_id, pc.evidence_id AS work_evidence_id,
           event.id AS activity_event_id, pc.statement AS work_statement, s.company_proof,
           ARRAY(SELECT jsonb_array_elements_text(coalesce(s.source_attributes->'tags', '[]'))) AS product_tags,
           ARRAY(SELECT jsonb_array_elements_text(coalesce(s.source_attributes->'functions', '[]'))) AS functions,
           s.source_attributes->>'sector' AS sector, pc.claim_type,
           coalesce(event.activity, 0) AS activity, s.fetched_at AS checked_at
         FROM products s JOIN hits ON hits.company_id = s.company_id CROSS JOIN claims pc
         LEFT JOIN LATERAL (
           SELECT signals.id, signals.activity FROM (
             SELECT ce.id, CASE
               WHEN current_date - dates.earliest <= 30 THEN 100
               WHEN current_date - dates.earliest <= 90 THEN 60
               WHEN current_date - dates.earliest <= 180 THEN 25 ELSE 0 END AS activity
             FROM zenv.company_events ce JOIN zenv.evidence proof ON proof.id = ce.evidence_id
             CROSS JOIN LATERAL (
               SELECT CASE ce.date_precision WHEN 'day' THEN ce.effective_date
                 WHEN 'month' THEN date_trunc('month', ce.effective_date::timestamp)::date
                 WHEN 'year' THEN date_trunc('year', ce.effective_date::timestamp)::date END AS earliest
             ) dates
             WHERE ce.company_id = s.company_id AND dates.earliest <= current_date
               AND ce.effective_date <= current_date
               AND ce.event_type IN ('launch', 'release', 'funding', 'accelerator', 'growth')
               AND proof.scope = 'public' AND proof.permission_scope = 'catalog' AND proof.verification_state = 'verified'
               AND NOT EXISTS (SELECT FROM zenv.evidence newer WHERE newer.supersedes_id = proof.id)
           ) signals WHERE signals.activity > 0 ORDER BY signals.activity DESC, signals.id LIMIT 1
         ) event ON true"
    ).bind(owner).bind(profile).fetch_all(db).await?)
}

pub(crate) struct DiscoveryCoverage<'a> {
    owner: Uuid,
    profile: Uuid,
    preferences: &'a BTreeMap<String, Preference>,
    excluded_companies: BTreeSet<Uuid>,
}

impl DiscoveryCoverage<'_> {
    pub(crate) async fn count(&self, db: &mut PgConnection) -> Result<usize> {
        let rows = catalog(db, self.owner, self.profile).await?;
        Ok(rank(rows, self.preferences)
            .into_iter()
            .filter(|item| !self.excluded_companies.contains(&item.evidence.company_id))
            .count())
    }
}

pub(crate) async fn create_run(
    State(state): State<AppState>,
    Extension(identity): Extension<Identity>,
    headers: HeaderMap,
    Body(mut input): Body<RunInput>,
) -> Result<JsonResponse> {
    let request = Idempotency::new(&headers, "match_run", &input)?;
    let mut tx = state.db.begin().await?;
    let owner = db::candidate(&mut tx, identity, true).await?;
    owner.active()?;
    if let Some(response) = request.replay(&mut tx, owner.id).await? {
        return Ok(response);
    }
    let profile_revision: i64 = sqlx::query_scalar(
        "SELECT revision FROM zenv.profile_versions WHERE id = $1 AND candidate_id = $2",
    )
    .bind(input.profile_version_id)
    .bind(owner.id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(ApiError::not_found)?;
    if profile_revision != owner.profile_revision {
        return Err(ApiError::conflict(owner.profile_revision));
    }
    let has_claims: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM zenv.profile_claims WHERE profile_id = $1 AND candidate_id = $2 AND state IN ('accepted', 'edited'))"
    ).bind(input.profile_version_id).bind(owner.id).fetch_one(&mut *tx).await?;
    if !has_claims {
        return Err(ApiError::invalid(
            "profile_version_id",
            "Confirm at least one work example before finding matches.",
        ));
    }

    let saved: Vec<(String, sqlx::types::Json<PreferenceValue>, bool)> =
        sqlx::query_as("SELECT key, value, required FROM zenv.preferences WHERE candidate_id = $1")
            .bind(owner.id)
            .fetch_all(&mut *tx)
            .await?;
    let mut preferences: BTreeMap<_, _> = saved
        .into_iter()
        .map(|(key, value, required)| {
            (
                key,
                Preference {
                    value: value.0,
                    required,
                },
            )
        })
        .collect();
    for (key, entry) in &mut input.current_run_preferences {
        validate_preference(key, entry)?;
    }
    for (key, entry) in input.current_run_preferences {
        if matches!(
            key.as_str(),
            "work_countries" | "work_authorizations" | "timezones" | "willing_to_relocate"
        ) && preferences.contains_key(&key)
        {
            continue;
        }
        preferences.insert(key, entry);
    }

    let opted_in = matches!(
        preferences.get("exploratory_outreach"),
        Some(Preference {
            value: PreferenceValue::Flag(true),
            ..
        })
    );
    let mut items = if opted_in {
        rank(
            catalog(&mut tx, owner.id, input.profile_version_id).await?,
            &preferences,
        )
    } else {
        Vec::new()
    };
    let mut roles =
        crate::roles::shortlist(&mut tx, owner.id, input.profile_version_id, &preferences).await?;
    let mut role_companies: BTreeSet<_> = roles.iter().map(|role| role.company).collect();
    items.retain(|item| !role_companies.contains(&item.evidence.company_id));
    let run = Uuid::new_v4();
    let job = db::completed_job(
        &mut tx,
        owner.id,
        "match_run",
        owner.profile_revision,
        Some(run),
    )
    .await?;
    let shortage = 5usize.saturating_sub(items.len());
    let outcome = if opted_in
        && (shortage > 0 || input.additional_discovery)
        && crate::discovery::configured()
    {
        let tags: Vec<String> = sqlx::query_scalar(
            "SELECT DISTINCT unnest(c.tags) AS tag FROM zenv.profile_claims c JOIN zenv.evidence e ON e.id=c.evidence_id
             WHERE c.candidate_id=$1 AND c.profile_id=$2 AND e.verification_state='verified' ORDER BY tag LIMIT 60"
        ).bind(owner.id).bind(input.profile_version_id).fetch_all(&mut *tx).await?;
        let coverage = DiscoveryCoverage {
            owner: owner.id,
            profile: input.profile_version_id,
            preferences: &preferences,
            excluded_companies: items
                .iter()
                .map(|item| item.evidence.company_id)
                .chain(role_companies.iter().copied())
                .collect(),
        };
        let outcome =
            crate::discovery::search_catalog(&mut tx, job, &tags, shortage.max(1), &coverage)
                .await?;
        if outcome == "live_discovery_verified" {
            roles =
                crate::roles::shortlist(&mut tx, owner.id, input.profile_version_id, &preferences)
                    .await?;
            role_companies = roles.iter().map(|role| role.company).collect();
            items = rank(
                catalog(&mut tx, owner.id, input.profile_version_id).await?,
                &preferences,
            );
            items.retain(|item| !role_companies.contains(&item.evidence.company_id));
        } else if matches!(
            outcome,
            "providers_unavailable" | "provider_budget_unavailable"
        ) {
            sqlx::query(
                "UPDATE zenv.jobs SET state='succeeded_with_fallback', reason=$2 WHERE id=$1",
            )
            .bind(job)
            .bind(outcome)
            .execute(&mut *tx)
            .await?;
        }
        outcome
    } else if !opted_in {
        "exploratory_outreach_disabled"
    } else if input.additional_discovery {
        "additional_discovery_unavailable"
    } else if items.is_empty() {
        "no_catalog_matches"
    } else {
        "catalog_only"
    };
    sqlx::query("INSERT INTO zenv.match_runs (id, candidate_id, profile_id, preference_revision, job_id, ranking_version, discovery_outcome)
                 VALUES ($1, $2, $3, $4, $5, 'catalog-evidence-v2', $6)")
        .bind(run).bind(owner.id).bind(input.profile_version_id).bind(owner.preference_revision)
        .bind(job).bind(outcome).execute(&mut *tx).await?;
    for item in items.into_iter().take(5) {
        let evidence = item.evidence;
        sqlx::query("INSERT INTO zenv.match_items (candidate_id, match_run_id, company_id, company_evidence_id,
                        work_evidence_id, activity_event_id, result_type, eligibility, reason, feature_values,
                        baseline_score, final_score, checked_at)
                     VALUES ($1, $2, $3, $4, $5, $6, 'cold_outreach', 'unestablished', $7, $8, $9, $9, $10)")
            .bind(owner.id).bind(run).bind(evidence.company_id).bind(evidence.company_evidence_id)
            .bind(evidence.work_evidence_id).bind(evidence.activity_event_id).bind(item.reason)
            .bind(item.features).bind(item.score).bind(evidence.checked_at).execute(&mut *tx).await?;
    }
    for item in roles {
        sqlx::query("INSERT INTO zenv.match_items (candidate_id,match_run_id,company_id,company_evidence_id,work_evidence_id,
            selected_role_id,role_cards,result_type,eligibility,reason,feature_values,baseline_score,final_score,checked_at)
            VALUES ($1,$2,$3,$4,$5,$6,$7,'open_role',$8,$9,$10,$11,$11,$12)")
            .bind(owner.id).bind(run).bind(item.company).bind(item.role_evidence_id).bind(item.work_evidence_id)
            .bind(item.role_id).bind(json!(item.cards)).bind(item.eligibility).bind(item.reason)
            .bind(item.features).bind(item.score).bind(item.checked).execute(&mut *tx).await?;
    }
    if crate::jobs::rerank_enabled() {
        sqlx::query("UPDATE zenv.jobs SET kind='match_rerank',state='queued',finished_at=NULL,
            payload=jsonb_build_object('run_id',$2::uuid) WHERE id=$1 AND EXISTS(SELECT FROM zenv.match_items WHERE match_run_id=$2)")
            .bind(job).bind(run).execute(&mut *tx).await?;
    }
    let response = request
        .save(
            &mut tx,
            owner.id,
            StatusCode::ACCEPTED,
            json!({"job_id": job, "match_run_id": run}),
        )
        .await?;
    tx.commit().await?;
    Ok(response)
}

pub(crate) async fn get_run(
    State(state): State<AppState>,
    Extension(identity): Extension<Identity>,
    Path(run): Path<String>,
) -> Result<Json<Value>> {
    let run = db::id(&run)?;
    let mut tx = state.db.begin().await?;
    let owner = db::candidate(&mut tx, identity, false).await?;
    owner.active()?;
    let mut result: Value = sqlx::query_scalar(
        "SELECT jsonb_build_object('id', id, 'job_id', job_id, 'profile_version_id', profile_id, 'created_at', created_at,
            'discovery_outcome', discovery_outcome, 'ranking_version', ranking_version, 'preference_revision', preference_revision)
         FROM zenv.match_runs WHERE id = $1 AND candidate_id = $2 AND preference_revision = $3 AND invalidated_at IS NULL"
    ).bind(run).bind(owner.id).bind(owner.preference_revision).fetch_optional(&mut *tx).await?.ok_or_else(ApiError::not_found)?;
    let cards: Vec<Value> = sqlx::query_scalar(
        "SELECT jsonb_build_object('id', m.id, 'company', jsonb_build_object('id', c.id, 'name', c.canonical_name, 'website', c.website_url,
          'headquarters', c.headquarters_claim), 'result_type', m.result_type, 'eligibility', m.eligibility,
          'reason', m.reason, 'last_checked_at', m.checked_at, 'baseline_score', m.baseline_score, 'final_score', m.final_score, 'model_adjustment', m.model_adjustment,
          'feature_values', m.feature_values, 'evidence_ids', array_remove(ARRAY[m.company_evidence_id, m.work_evidence_id, ce.evidence_id], NULL),
          'contact_route_status', m.contact_route_status, 'selected_role', m.role_cards->0,
          'additional_roles', coalesce(current_roles.additional, '[]'::jsonb))
         FROM zenv.match_items m JOIN zenv.companies c ON c.id = m.company_id
         LEFT JOIN zenv.company_events ce ON ce.id = m.activity_event_id
         LEFT JOIN LATERAL (
           SELECT jsonb_agg(saved.card ORDER BY saved.position) FILTER (WHERE saved.position > 1) AS additional,
                  bool_or(saved.position = 1 AND role.id = m.selected_role_id) AS primary_current
           FROM jsonb_array_elements(m.role_cards) WITH ORDINALITY AS saved(card, position)
           JOIN zenv.roles role ON role.company_id = m.company_id AND role.id::text = saved.card->>'id'
           JOIN zenv.evidence proof ON proof.id = role.evidence_id AND proof.id::text = saved.card->>'evidence_id'
           WHERE role.state = 'open' AND proof.verification_state = 'verified'
             AND NOT EXISTS (SELECT FROM zenv.evidence newer WHERE newer.supersedes_id = proof.id)
         ) current_roles ON m.selected_role_id IS NOT NULL
         WHERE m.match_run_id = $1 AND m.candidate_id = $2
           AND (m.selected_role_id IS NULL OR current_roles.primary_current)
         ORDER BY m.final_score DESC, m.checked_at DESC, m.company_id"
    ).bind(run).bind(owner.id).fetch_all(&mut *tx).await?;
    let (open, cold): (Vec<_>, Vec<_>) = cards
        .into_iter()
        .partition(|card| card["result_type"] == "open_role");
    result["cold_outreach"] = json!(cold);
    result["open_roles"] = json!(open);
    tx.commit().await?;
    Ok(Json(result))
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ContactInput {
    intent: Option<String>,
}

pub(crate) async fn find_contact(
    State(state): State<AppState>,
    Extension(identity): Extension<Identity>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Body(input): Body<ContactInput>,
) -> Result<JsonResponse> {
    let match_id = db::id(&id)?;
    let request = Idempotency::new(&headers, format!("contact/{match_id}"), &input)?;
    if !matches!(
        input.intent.as_deref(),
        None | Some("work_inquiries" | "general_inquiries" | "applications")
    ) {
        return Err(ApiError::invalid(
            "intent",
            "Use work_inquiries, general_inquiries, or applications.",
        ));
    }
    let mut tx = state.db.begin().await?;
    let owner = db::candidate(&mut tx, identity, true).await?;
    owner.active()?;
    let company: Uuid = sqlx::query_scalar(
        "SELECT m.company_id FROM zenv.match_items m JOIN zenv.match_runs r ON r.id=m.match_run_id
            WHERE m.id = $1 AND m.candidate_id = $2 AND r.preference_revision = $3 AND r.invalidated_at IS NULL",
    )
    .bind(match_id)
    .bind(owner.id)
    .bind(owner.preference_revision)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(ApiError::not_found)?;
    if let Some(response) = request.replay(&mut tx, owner.id).await? {
        return Ok(response);
    }
    let mut contact: Option<Value> = sqlx::query_scalar(
        "SELECT jsonb_build_object('id', c.id, 'label', c.label, 'purpose', c.purpose, 'channel', c.channel,
           'address', c.address, 'provenance', c.provenance, 'mailbox_status', c.mailbox_status,
           'evidence_id', c.evidence_id, 'last_checked_at', c.checked_at)
         FROM zenv.contacts c JOIN zenv.evidence e ON e.id = c.evidence_id
         WHERE c.company_id = $1 AND c.provenance = 'public' AND c.suppressed_at IS NULL
           AND e.scope = 'public' AND e.verification_state = 'verified'
           AND NOT EXISTS (SELECT FROM zenv.evidence newer WHERE newer.supersedes_id = e.id)
           AND CASE WHEN $2::text IS NULL THEN c.purpose IN ('work_inquiries', 'general_inquiries') ELSE c.purpose = $2 END
         ORDER BY (c.purpose = 'work_inquiries') DESC, c.checked_at DESC, c.id LIMIT 1"
    ).bind(company).bind(input.intent.as_deref()).fetch_optional(&mut *tx).await?;
    if contact.is_none() && input.intent.as_deref() == Some("applications") {
        contact = sqlx::query_scalar("SELECT jsonb_build_object('id',r.id,'role_id',r.id,'label','Official application',
          'channel','url','address',r.apply_url,'purpose','applications','provenance','official','evidence_id',r.evidence_id,
          'last_checked_at',r.last_seen_at) FROM zenv.roles r JOIN zenv.match_items m ON m.selected_role_id=r.id
          JOIN zenv.evidence e ON e.id=r.evidence_id WHERE m.id=$1 AND m.candidate_id=$2 AND r.state='open'
            AND e.verification_state='verified' AND NOT EXISTS(SELECT FROM zenv.evidence newer WHERE newer.supersedes_id=e.id)")
            .bind(match_id).bind(owner.id).fetch_optional(&mut *tx).await?;
    }
    if contact.is_none() && std::env::var("LIVE_CONTACT_LOOKUP").is_ok_and(|value| value == "true")
    {
        contact =
            crate::discovery::lookup_contact(&mut tx, company, input.intent.as_deref()).await?;
    }
    let status = if contact.is_some() {
        "public_route_found"
    } else {
        "no_public_contact_found"
    };
    sqlx::query(
        "UPDATE zenv.match_items SET contact_route_status = $3 WHERE id = $1 AND candidate_id = $2",
    )
    .bind(match_id)
    .bind(owner.id)
    .bind(status)
    .execute(&mut *tx)
    .await?;
    let response = request
        .save(
            &mut tx,
            owner.id,
            StatusCode::OK,
            json!({"status": status, "contact": contact}),
        )
        .await?;
    tx.commit().await?;
    Ok(response)
}

pub(crate) async fn get_evidence(
    State(state): State<AppState>,
    Extension(identity): Extension<Identity>,
    Path(evidence_id): Path<String>,
) -> Result<Json<Value>> {
    let mut tx = state.db.begin().await?;
    let owner = db::candidate(&mut tx, identity, false).await?;
    owner.active()?;
    let evidence: Value = sqlx::query_scalar(
        "SELECT jsonb_build_object('id', e.id, 'claim', e.claim, 'excerpt', e.excerpt, 'publisher', e.publisher,
          'url', e.final_url, 'source_locator', e.source_locator, 'source_observed_at', e.observed_at,
          'last_checked_at', e.fetched_at, 'verification_state', e.verification_state)
         FROM zenv.evidence e WHERE e.id = $1 AND (
           (e.owner_id = $2 AND e.verification_state <> 'withdrawn') OR (e.scope = 'public' AND EXISTS (
             SELECT FROM zenv.match_items m LEFT JOIN zenv.company_events ce ON ce.id = m.activity_event_id
             WHERE m.candidate_id = $2 AND (
               m.company_evidence_id = e.id OR ce.evidence_id = e.id OR EXISTS (
                 SELECT FROM jsonb_array_elements(m.role_cards) card WHERE card->>'evidence_id' = e.id::text
               ) OR EXISTS (
                 SELECT FROM zenv.contacts c WHERE c.evidence_id = e.id AND c.company_id = m.company_id
                   AND c.provenance = 'public' AND c.suppressed_at IS NULL AND e.verification_state = 'verified'
               )
             )
           ))
         )"
    ).bind(db::id(&evidence_id)?).bind(owner.id).fetch_optional(&mut *tx).await?.ok_or_else(ApiError::not_found)?;
    tx.commit().await?;
    Ok(Json(evidence))
}
