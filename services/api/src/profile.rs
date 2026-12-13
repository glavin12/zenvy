use std::collections::HashSet;

use axum::{
    Extension, Json,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{FromRow, PgConnection};
use uuid::Uuid;

use crate::{
    AppState,
    auth::Identity,
    db::{self, Idempotency, bounded_text},
    error::{ApiError, Body, JsonResponse, Result},
};

#[derive(Clone, Deserialize, Serialize)]
#[serde(untagged)]
pub(crate) enum PreferenceValue {
    Tags(Vec<String>),
    Flag(bool),
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Preference {
    pub value: PreferenceValue,
    #[serde(default)]
    pub required: bool,
}

pub(crate) fn validate_preference(key: &str, preference: &mut Preference) -> Result<()> {
    match (key, &mut preference.value) {
        (key, PreferenceValue::Tags(tags))
            if supported_preference(key)
                && !matches!(key, "exploratory_outreach" | "willing_to_relocate") =>
        {
            db::tags(tags, key)
        }
        ("exploratory_outreach" | "willing_to_relocate", PreferenceValue::Flag(_))
            if !preference.required =>
        {
            Ok(())
        }
        _ => Err(ApiError::invalid(
            key,
            "Use a supported preference key and value type.",
        )),
    }
}

fn supported_preference(key: &str) -> bool {
    matches!(
        key,
        "target_functions"
            | "sectors"
            | "exploratory_outreach"
            | "levels"
            | "employment_types"
            | "work_modes"
            | "work_countries"
            | "work_authorizations"
            | "timezones"
            | "willing_to_relocate"
    )
}

pub(crate) async fn write_preference(
    db: &mut PgConnection,
    owner: Uuid,
    key: &str,
    entry: &Preference,
    revision: i64,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO zenv.preferences (candidate_id, key, value, required, revision)
         VALUES ($1, $2, $3, $4, $5)
         ON CONFLICT (candidate_id, key, scope) DO UPDATE
         SET value = excluded.value, required = excluded.required, revision = excluded.revision, confirmed_at = now()"
    ).bind(owner).bind(key).bind(sqlx::types::Json(&entry.value)).bind(entry.required).bind(revision)
        .execute(db).await?;
    Ok(())
}

pub(crate) async fn get_preferences(
    State(state): State<AppState>,
    Extension(identity): Extension<Identity>,
) -> Result<Json<Value>> {
    let mut tx = state.db.begin().await?;
    let owner = db::candidate(&mut tx, identity, false).await?;
    owner.active()?;
    let entries: Vec<Value> = sqlx::query_scalar(
        "SELECT jsonb_build_object('key', key, 'scope', scope, 'value', value, 'required', required,
          'confirmation_source', confirmation_source, 'confirmed_at', confirmed_at, 'revision', revision)
         FROM zenv.preferences WHERE candidate_id = $1 ORDER BY key"
    ).bind(owner.id).fetch_all(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(
        json!({"preference_revision": owner.preference_revision, "preferences": entries}),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SavePreference {
    expected_revision: i64,
    value: PreferenceValue,
    #[serde(default)]
    required: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ExpectedRevision {
    expected_revision: i64,
}

pub(crate) async fn save_preference(
    State(state): State<AppState>,
    Extension(identity): Extension<Identity>,
    Path(key): Path<String>,
    Body(input): Body<SavePreference>,
) -> Result<Json<Value>> {
    let mut entry = Preference {
        value: input.value,
        required: input.required,
    };
    validate_preference(&key, &mut entry)?;
    let mut tx = state.db.begin().await?;
    let owner = db::candidate(&mut tx, identity, true).await?;
    owner.active()?;
    if input.expected_revision != owner.preference_revision {
        return Err(ApiError::conflict(owner.preference_revision));
    }
    let revision = owner.preference_revision + 1;
    write_preference(&mut tx, owner.id, &key, &entry, revision).await?;
    sqlx::query("UPDATE zenv.candidates SET preference_revision = $2 WHERE id = $1")
        .bind(owner.id)
        .bind(revision)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Json(json!({"preference_revision": revision})))
}

pub(crate) async fn forget_preference(
    State(state): State<AppState>,
    Extension(identity): Extension<Identity>,
    Path(key): Path<String>,
    Body(input): Body<ExpectedRevision>,
) -> Result<Json<Value>> {
    if !supported_preference(&key) {
        return Err(ApiError::not_found());
    }
    let mut tx = state.db.begin().await?;
    let owner = db::candidate(&mut tx, identity, true).await?;
    owner.active()?;
    if input.expected_revision != owner.preference_revision {
        return Err(ApiError::conflict(owner.preference_revision));
    }
    let deleted = sqlx::query("DELETE FROM zenv.preferences WHERE candidate_id = $1 AND key = $2")
        .bind(owner.id)
        .bind(&key)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    let revision = owner.preference_revision + deleted as i64;
    if deleted > 0 {
        sqlx::query("UPDATE zenv.candidates SET preference_revision = $2 WHERE id = $1")
            .bind(owner.id)
            .bind(revision)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(Json(json!({"preference_revision": revision})))
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ClaimInput {
    id: Option<Uuid>,
    proposal_id: Option<Uuid>,
    claim_type: String,
    statement: String,
    tags: Vec<String>,
    ownership: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ConfirmProfile {
    expected_revision: i64,
    expected_source_revision: Option<i64>,
    expected_preference_revision: Option<i64>,
    display_name: Option<String>,
    #[serde(default)]
    claims: Vec<ClaimInput>,
    #[serde(default)]
    removals: Vec<Uuid>,
    #[serde(default)]
    preferences: std::collections::BTreeMap<String, Preference>,
}

#[derive(FromRow)]
struct ExistingClaim {
    id: Uuid,
    evidence_id: Uuid,
    claim_type: String,
    statement: String,
    tags: Vec<String>,
    ownership: String,
    state: String,
}

async fn profile_view(db: &mut PgConnection, owner: Uuid, revision: i64) -> Result<Value> {
    let version: Option<Value> = sqlx::query_scalar(
        "SELECT jsonb_build_object('id', p.id, 'revision', p.revision, 'confirmed_at', p.confirmed_at,
            'claims', coalesce((SELECT jsonb_agg(jsonb_build_object('id', c.id, 'claim_type', c.claim_type,
             'statement', c.statement, 'tags', c.tags, 'ownership', c.ownership, 'state', c.state,
             'evidence_id', e.id, 'source', e.source_tier) ORDER BY c.id) FROM zenv.profile_claims c
             JOIN zenv.evidence e ON e.id = c.evidence_id WHERE c.candidate_id = p.candidate_id AND c.profile_id = p.id), '[]'::jsonb))
         FROM zenv.profile_versions p WHERE p.candidate_id = $1 AND p.revision = $2"
    ).bind(owner).bind(revision).fetch_optional(db).await?;
    Ok(
        json!({"profile_revision": revision, "confirmed_version": version, "latest_extraction": null, "proposed_claims": []}),
    )
}

pub(crate) async fn get_profile(
    State(state): State<AppState>,
    Extension(identity): Extension<Identity>,
) -> Result<Json<Value>> {
    let mut tx = state.db.begin().await?;
    let owner = db::candidate(&mut tx, identity, false).await?;
    owner.active()?;
    let mut result = profile_view(&mut tx, owner.id, owner.profile_revision).await?;
    crate::extraction::review(&mut tx, owner.id, &mut result).await?;
    result["display_name"] = json!(owner.display_name);
    result["preference_revision"] = json!(owner.preference_revision);
    tx.commit().await?;
    Ok(Json(result))
}

pub(crate) async fn confirm_profile(
    State(state): State<AppState>,
    Extension(identity): Extension<Identity>,
    headers: HeaderMap,
    Body(mut input): Body<ConfirmProfile>,
) -> Result<JsonResponse> {
    let request = Idempotency::new(&headers, "profile_version", &input)?;
    let mut tx = state.db.begin().await?;
    let owner = db::candidate(&mut tx, identity, true).await?;
    owner.active()?;
    if let Some(response) = request.replay(&mut tx, owner.id).await? {
        return Ok(response);
    }
    if input.expected_revision != owner.profile_revision {
        return Err(ApiError::conflict(owner.profile_revision));
    }
    if let Some(name) = &input.display_name {
        bounded_text(name, 120, "display_name")?;
    }
    if input.claims.len() > 30 || input.removals.len() > 30 {
        return Err(ApiError::invalid(
            "claims",
            "Limit each edit to 30 claims and 30 removals.",
        ));
    }
    let mut revised: HashSet<_> = input.removals.iter().copied().collect();
    if revised.len() != input.removals.len() {
        return Err(ApiError::invalid(
            "removals",
            "Each removal must identify a different claim.",
        ));
    }
    let mut proposals = HashSet::new();
    for claim in &mut input.claims {
        if claim.proposal_id.is_some_and(|id| !proposals.insert(id)) {
            return Err(ApiError::invalid(
                "proposal_id",
                "Each review proposal can be accepted once per version.",
            ));
        }
        if claim.id.is_some_and(|id| !revised.insert(id)) {
            return Err(ApiError::invalid(
                "claims",
                "Each changed claim must appear only once.",
            ));
        }
        if !matches!(claim.claim_type.as_str(), "project" | "skill" | "task") {
            return Err(ApiError::invalid(
                "claim_type",
                "Use project, skill, or task.",
            ));
        }
        bounded_text(&claim.statement, 1000, "statement")?;
        bounded_text(&claim.ownership, 300, "ownership")?;
        db::tags(&mut claim.tags, "tags")?;
    }
    let old: Vec<ExistingClaim> = sqlx::query_as(
        "SELECT c.id, c.evidence_id, c.claim_type, c.statement, c.tags, c.ownership, c.state
         FROM zenv.profile_claims c JOIN zenv.profile_versions p ON p.id = c.profile_id
         WHERE c.candidate_id = $1 AND p.revision = $2",
    )
    .bind(owner.id)
    .bind(owner.profile_revision)
    .fetch_all(&mut *tx)
    .await?;
    if revised
        .iter()
        .any(|id| !old.iter().any(|claim| claim.id == *id))
    {
        return Err(ApiError::not_found());
    }
    if old.len() - revised.len() + input.claims.len() > 30 {
        return Err(ApiError::invalid(
            "claims",
            "A confirmed profile can contain up to 30 claims.",
        ));
    }
    let revision = owner.profile_revision + 1;
    let profile_id: Uuid = sqlx::query_scalar(
        "INSERT INTO zenv.profile_versions (candidate_id, revision) VALUES ($1, $2) RETURNING id",
    )
    .bind(owner.id)
    .bind(revision)
    .fetch_one(&mut *tx)
    .await?;
    for claim in old.into_iter().filter(|claim| !revised.contains(&claim.id)) {
        sqlx::query("INSERT INTO zenv.profile_claims (profile_id, candidate_id, evidence_id, claim_type, statement, tags, ownership, state)
                     VALUES ($1, $2, $3, $4, $5, $6, $7, $8)")
            .bind(profile_id).bind(owner.id).bind(claim.evidence_id).bind(claim.claim_type)
            .bind(claim.statement).bind(claim.tags).bind(claim.ownership).bind(claim.state).execute(&mut *tx).await?;
    }
    for claim in input.claims {
        let proof = if let Some(proposal) = claim.proposal_id {
            Some(
                crate::extraction::provenance(
                    &mut tx,
                    owner.id,
                    proposal,
                    input.expected_source_revision,
                )
                .await?,
            )
        } else {
            None
        };
        let (excerpt, locator, url, tier, connection, repo) = match &proof {
            Some(proof) => (
                &proof.excerpt,
                proof.locator.as_deref(),
                proof.public_url.as_deref(),
                proof.source_kind.as_str(),
                proof.connection_id,
                proof.github_repo_id,
            ),
            None => (&claim.statement, None, None, "user_statement", None, None),
        };
        let evidence: Uuid = sqlx::query_scalar(
            "INSERT INTO zenv.evidence (owner_id, scope, subject, field, claim, excerpt, publisher, source_tier, observed_at,
             permission_scope, verification_state, source_locator, original_url, final_url, github_connection_id, github_repo_id)
             VALUES ($1,'private','candidate',$2,$3,$4,'Candidate',$5,now(),'owner','verified',$6,$7,$7,$8,$9) RETURNING id"
        ).bind(owner.id).bind(&claim.claim_type).bind(&claim.statement).bind(excerpt).bind(tier)
            .bind(locator).bind(url).bind(connection).bind(repo).fetch_one(&mut *tx).await?;
        sqlx::query("INSERT INTO zenv.profile_claims (profile_id, candidate_id, evidence_id, claim_type, statement, tags, ownership, state)
                     VALUES ($1, $2, $3, $4, $5, $6, $7, $8)")
            .bind(profile_id).bind(owner.id).bind(evidence).bind(claim.claim_type)
            .bind(claim.statement).bind(claim.tags).bind(claim.ownership).bind(if claim.id.is_some() { "edited" } else { "accepted" })
            .execute(&mut *tx).await?;
    }
    let mut preference_revision = owner.preference_revision;
    if !input.preferences.is_empty() {
        if input.expected_preference_revision != Some(preference_revision) {
            return Err(ApiError::conflict(preference_revision));
        }
        preference_revision += 1;
        for (key, mut preference) in input.preferences {
            validate_preference(&key, &mut preference)?;
            write_preference(&mut tx, owner.id, &key, &preference, preference_revision).await?;
        }
    }
    sqlx::query(
        "UPDATE zenv.candidates SET profile_revision = $2, preference_revision = $3,
         display_name = coalesce($4, display_name), consented_at = coalesce(consented_at, now()) WHERE id = $1"
    ).bind(owner.id).bind(revision).bind(preference_revision).bind(&input.display_name).execute(&mut *tx).await?;
    let mut view = profile_view(&mut tx, owner.id, revision).await?;
    view["display_name"] = json!(input.display_name.or(owner.display_name));
    view["preference_revision"] = json!(preference_revision);
    let response = request
        .save(&mut tx, owner.id, StatusCode::CREATED, view)
        .await?;
    tx.commit().await?;
    Ok(response)
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DeleteProfile {
    confirm: bool,
}

pub(crate) async fn delete_profile(
    State(state): State<AppState>,
    Extension(identity): Extension<Identity>,
    headers: HeaderMap,
    Body(input): Body<DeleteProfile>,
) -> Result<JsonResponse> {
    let request = Idempotency::new(&headers, "profile_deletion", &input)?;
    if !input.confirm {
        return Err(ApiError::invalid("confirm", "Confirm deletion explicitly."));
    }
    let mut tx = state.db.begin().await?;
    let owner = db::candidate(&mut tx, identity, true).await?;
    if let Some(response) = request.replay(&mut tx, owner.id).await? {
        return Ok(response);
    }
    owner.active()?;
    for query in [
        "DELETE FROM zenv.github_oauth_states WHERE candidate_id = $1",
        "DELETE FROM zenv.github_connections WHERE candidate_id = $1",
        "DELETE FROM zenv.profile_extractions WHERE candidate_id = $1",
        "DELETE FROM zenv.jobs WHERE candidate_id = $1",
        "DELETE FROM zenv.profile_versions WHERE candidate_id = $1",
        "DELETE FROM zenv.evidence WHERE owner_id = $1",
        "DELETE FROM zenv.preferences WHERE candidate_id = $1",
        "DELETE FROM zenv.saved_companies WHERE candidate_id = $1",
        "DELETE FROM zenv.idempotency WHERE candidate_id = $1",
        "UPDATE zenv.candidates SET display_name = NULL, consented_at = NULL, deleted_at = now(),
         profile_revision = 0, preference_revision = 0, source_revision = 0 WHERE id = $1",
    ] {
        sqlx::query(query).bind(owner.id).execute(&mut *tx).await?;
    }
    let job = db::completed_job(&mut tx, owner.id, "profile_deletion", 0, None).await?;
    let response = request
        .save(
            &mut tx,
            owner.id,
            StatusCode::ACCEPTED,
            json!({"job_id": job}),
        )
        .await?;
    tx.commit().await?;
    Ok(response)
}
