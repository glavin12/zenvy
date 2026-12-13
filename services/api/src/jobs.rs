use std::{collections::BTreeSet, env};

use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, StatusCode, header},
    response::IntoResponse,
};
use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{FromRow, PgConnection};
use subtle::ConstantTimeEq;
use uuid::Uuid;

use crate::{
    AppState, db,
    error::{ApiError, Body, Result},
    extraction,
};

const LEASE_SECONDS: i32 = 90;

pub(crate) fn enabled() -> bool {
    env::var("WORKER_API_TOKEN").is_ok_and(|token| token.len() >= 32)
}

pub(crate) fn rerank_enabled() -> bool {
    enabled() && env::var("KIMI_RERANK_ENABLED").is_ok_and(|value| value == "true")
}

fn authenticate(headers: &HeaderMap, variable: &str) -> Result<()> {
    let supplied = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "));
    let authorised = env::var(variable)
        .ok()
        .filter(|value| value.len() >= 32)
        .zip(supplied)
        .is_some_and(|(secret, token)| bool::from(secret.as_bytes().ct_eq(token.as_bytes())));
    if !authorised {
        return Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            "service_authentication_required",
            "A valid service credential is required.",
        ));
    }
    Ok(())
}

fn worker(headers: &HeaderMap) -> Result<&str> {
    authenticate(headers, "WORKER_API_TOKEN")?;
    headers
        .get("x-worker-id")
        .and_then(|value| value.to_str().ok())
        .filter(|id| {
            (1..=100).contains(&id.len())
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        })
        .ok_or_else(|| ApiError::invalid("x-worker-id", "Provide a stable worker ID."))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Schedule {
    day: NaiveDate,
}
pub(crate) async fn schedule(
    State(state): State<AppState>,
    headers: HeaderMap,
    Body(input): Body<Schedule>,
) -> Result<impl IntoResponse> {
    authenticate(&headers, "SCHEDULER_API_TOKEN")?;
    if input.day > Utc::now().date_naive() {
        return Err(ApiError::invalid("day", "Use the scheduled UTC day."));
    }
    let key = format!("catalog:{}", input.day);
    let job: Uuid = sqlx::query_scalar("INSERT INTO zenv.jobs (kind,state,work_key,payload)
        VALUES ('catalog_refresh','queued',$1,$2) ON CONFLICT (work_key) DO UPDATE SET work_key = excluded.work_key RETURNING id")
        .bind(key).bind(json!({"day":input.day})).fetch_one(&state.db).await?;
    Ok((StatusCode::ACCEPTED, Json(json!({"job_id":job}))))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Claim {
    kind: String,
}
#[derive(FromRow, Serialize)]
struct Claimed {
    id: Uuid,
    kind: String,
    input_revision: Option<i64>,
    lease_id: Uuid,
    lease_expires_at: DateTime<Utc>,
    attempt: i32,
}

pub(crate) async fn claim(
    State(state): State<AppState>,
    headers: HeaderMap,
    Body(input): Body<Claim>,
) -> Result<impl IntoResponse> {
    let owner = worker(&headers)?;
    let capabilities = match input.kind.as_str() {
        "profile_extraction" => &["packet", "reserve", "read_repo_readme", "read_repo_file"][..],
        "catalog_refresh" => &["refresh_catalog"][..],
        "match_rerank" => &["packet", "reserve"][..],
        _ => return Err(ApiError::invalid("kind", "Choose a supported job kind.")),
    };
    let mut tx = state.db.begin().await?;
    sqlx::query("UPDATE zenv.jobs SET state = 'failed', finished_at = now(), reason = 'attempts_exhausted'
        WHERE kind = $1 AND attempt >= 3 AND (state = 'queued' OR (state = 'running' AND lease_expires_at <= clock_timestamp()))")
        .bind(&input.kind).execute(&mut *tx).await?;
    let job: Option<Claimed> = sqlx::query_as("WITH next AS (
        SELECT id FROM zenv.jobs j WHERE j.kind = $1 AND attempt < 3 AND (retry_at IS NULL OR retry_at <= clock_timestamp())
         AND (state = 'queued' OR (state = 'running' AND lease_expires_at <= clock_timestamp()))
         AND (kind <> 'profile_extraction' OR EXISTS (SELECT FROM zenv.profile_extractions x WHERE x.job_id = j.id AND x.state = 'queued' AND x.expires_at > now()))
        ORDER BY created_at,id FOR UPDATE SKIP LOCKED LIMIT 1
        ) UPDATE zenv.jobs j SET state = 'running', lease_id = gen_random_uuid(), lease_expires_at = clock_timestamp() + make_interval(secs => $3),
            worker_id = $2, attempt = attempt + 1
        FROM next WHERE j.id = next.id RETURNING j.id,j.kind,j.input_revision,j.lease_id,j.lease_expires_at,j.attempt")
        .bind(&input.kind).bind(owner).bind(LEASE_SECONDS as f64).fetch_optional(&mut *tx).await?;
    tx.commit().await?;
    Ok(match job {
        Some(job) => (
            StatusCode::OK,
            Json(json!({"job":job,"capabilities":capabilities})),
        )
            .into_response(),
        None => StatusCode::NO_CONTENT.into_response(),
    })
}

#[derive(FromRow)]
struct Lease {
    candidate_id: Option<Uuid>,
    kind: String,
    payload: Value,
    attempt: i32,
}

fn stale() -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        "stale_lease",
        "This job lease is expired, superseded, or owned by another worker.",
    )
}

async fn leased(db: &mut PgConnection, job: Uuid, lease: Uuid, worker: &str) -> Result<Lease> {
    let owner: Option<Uuid> =
        sqlx::query_scalar("SELECT candidate_id FROM zenv.jobs WHERE id = $1")
            .bind(job)
            .fetch_optional(&mut *db)
            .await?
            .ok_or_else(ApiError::not_found)?;
    if let Some(owner) = owner {
        let active: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM zenv.candidates WHERE id = $1 AND deleted_at IS NULL FOR UPDATE",
        )
        .bind(owner)
        .fetch_optional(&mut *db)
        .await?;
        if active.is_none() {
            return Err(stale());
        }
    }
    sqlx::query_as("SELECT candidate_id,kind,payload,attempt FROM zenv.jobs WHERE id = $1
        AND state = 'running' AND lease_id = $2 AND worker_id = $3 AND lease_expires_at > clock_timestamp() FOR UPDATE")
        .bind(job).bind(lease).bind(worker).fetch_optional(db).await?.ok_or_else(stale)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Heartbeat {
    lease_id: Uuid,
}
pub(crate) async fn heartbeat(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Body(input): Body<Heartbeat>,
) -> Result<Json<Value>> {
    let worker = worker(&headers)?;
    let id = db::id(&id)?;
    let expires: DateTime<Utc> = sqlx::query_scalar("UPDATE zenv.jobs SET lease_expires_at = clock_timestamp() + make_interval(secs => $4)
        WHERE id = $1 AND lease_id = $2 AND worker_id = $3 AND state = 'running' AND lease_expires_at > clock_timestamp()
        RETURNING lease_expires_at")
        .bind(id).bind(input.lease_id).bind(worker).bind(LEASE_SECONDS as f64)
        .fetch_optional(&state.db).await?.ok_or_else(stale)?;
    Ok(Json(json!({"lease_expires_at":expires})))
}

async fn active_packet(db: &mut PgConnection, lease: &Lease, job: Uuid) -> Result<Uuid> {
    let owner = lease.candidate_id.ok_or_else(stale)?;
    let packet: Uuid = sqlx::query_scalar("SELECT x.id FROM zenv.profile_extractions x JOIN zenv.candidates c ON c.id = x.candidate_id
        WHERE x.job_id = $1 AND x.candidate_id = $2 AND x.revision = c.source_revision AND x.state = 'queued' AND x.expires_at > now()")
        .bind(job).bind(owner).fetch_optional(&mut *db).await?.ok_or_else(stale)?;
    if !crate::github::checked_packet(db, owner, packet).await? {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "source_access_changed",
            "GitHub access changed. Reconnect or start a new extraction.",
        ));
    }
    Ok(packet)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Step {
    lease_id: Uuid,
    units: Option<i32>,
    source_id: Option<Uuid>,
}
pub(crate) async fn step(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, step)): Path<(String, String)>,
    Body(input): Body<Step>,
) -> Result<Json<Value>> {
    let worker = worker(&headers)?;
    let id = db::id(&id)?;
    let mut tx = state.db.begin().await?;
    let lease = leased(&mut tx, id, input.lease_id, worker).await?;
    let response = match (lease.kind.as_str(), step.as_str()) {
        ("profile_extraction", "packet") => {
            let packet = active_packet(&mut tx, &lease, id).await?;
            let result: Vec<Value> = sqlx::query_scalar("SELECT jsonb_build_object('id', id, 'excerpt', sanitized_excerpt, 'tags', tags)
                FROM zenv.extraction_passages WHERE extraction_id = $1 AND approval IN ('public_or_resume','approved') ORDER BY id LIMIT 30")
                .bind(packet).fetch_all(&mut *tx).await?;
            json!({"extraction_id":packet,"passages":result})
        }
        ("profile_extraction", "read_repo_readme" | "read_repo_file") => {
            let packet = active_packet(&mut tx, &lease, id).await?;
            let source = input.source_id.ok_or_else(|| {
                ApiError::invalid("source_id", "Choose a selected repository source.")
            })?;
            let file_kind = if step == "read_repo_file" {
                "file"
            } else {
                "readme"
            };
            let result: Vec<Value> = sqlx::query_scalar("SELECT jsonb_build_object('id',p.id,'excerpt',p.sanitized_excerpt)
                FROM zenv.extraction_passages p JOIN zenv.extraction_sources s ON s.id=p.source_id
                WHERE p.extraction_id=$1 AND s.id=$2 AND s.file_kind=$3 AND p.approval IN ('public_or_resume','approved')
                ORDER BY p.id LIMIT 5")
                .bind(packet).bind(source).bind(file_kind).fetch_all(&mut *tx).await?;
            if result.is_empty() {
                return Err(ApiError::not_found());
            }
            json!({"source_id":source,"passages":result})
        }
        ("match_rerank", "packet") => {
            let run = active_rerank(&mut tx, &lease, id).await?;
            json!({"match_run_id":run,"candidates":rerank_packet(&mut tx,run).await?})
        }
        ("profile_extraction" | "match_rerank", "reserve") => {
            if lease.kind == "match_rerank" {
                active_rerank(&mut tx, &lease, id).await?;
            } else {
                active_packet(&mut tx, &lease, id).await?;
            }
            let units = input
                .units
                .filter(|units| (1..=20_000).contains(units))
                .ok_or_else(|| {
                    ApiError::invalid("units", "Reserve between 1 and 20,000 provider units.")
                });
            reserve(&mut tx, id, input.lease_id, "bedrock", units?).await?
        }
        ("catalog_refresh", "refresh_catalog") => {
            if let Some(prior) = lease.payload.get("refresh") {
                return Ok(Json(prior.clone()));
            }
            let result = crate::discovery::refresh(&mut tx).await?;
            let updated = sqlx::query(
                "UPDATE zenv.jobs SET payload = payload || jsonb_build_object('refresh',$3::jsonb)
                WHERE id = $1 AND lease_id = $2 AND lease_expires_at > clock_timestamp()",
            )
            .bind(id)
            .bind(input.lease_id)
            .bind(&result)
            .execute(&mut *tx)
            .await?
            .rows_affected();
            if updated != 1 {
                return Err(stale());
            }
            result
        }
        _ => return Err(ApiError::not_found()),
    };
    tx.commit().await?;
    Ok(Json(response))
}

pub(crate) async fn reserve(
    db: &mut PgConnection,
    job: Uuid,
    lease: Uuid,
    provider: &str,
    units: i32,
) -> Result<Value> {
    let budget_env = match provider {
        "bedrock" => "BEDROCK_MONTHLY_UNITS",
        "langsearch" => "LANGSEARCH_MONTHLY_CALLS",
        "tavily" => "TAVILY_MONTHLY_CALLS",
        _ => {
            return Err(ApiError::invalid(
                "provider",
                "Choose a supported provider.",
            ));
        }
    };
    let budget: i64 = env::var(budget_env)
        .ok()
        .and_then(|value| value.parse().ok())
        .filter(|value| *value > 0)
        .unwrap_or(0);
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1), 34)")
        .bind(provider)
        .execute(&mut *db)
        .await?;
    let existing: Option<(Uuid,i32)> = sqlx::query_as("SELECT id,reserved_units FROM zenv.provider_usage WHERE job_id = $1 AND lease_id = $2 AND provider = $3")
        .bind(job).bind(lease).bind(provider).fetch_optional(&mut *db).await?;
    if let Some((id, reserved)) = existing {
        if reserved != units {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "reservation_conflict",
                "This lease already has a reservation.",
            ));
        }
        return Ok(json!({"reservation_id":id,"reserved_units":reserved}));
    }
    let total: i64 = sqlx::query_scalar("SELECT coalesce(sum(coalesce(actual_units,reserved_units)),0)
        FROM zenv.provider_usage WHERE provider = $1 AND window_start = date_trunc('month', current_date::timestamp)::date")
        .bind(provider).fetch_one(&mut *db).await?;
    if total + i64::from(units) > budget {
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "provider_budget",
            "The provider budget is exhausted.",
        ));
    }
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO zenv.provider_usage (job_id,lease_id,provider,window_start,reserved_units)
        VALUES ($1,$2,$3,date_trunc('month', current_date::timestamp)::date,$4) RETURNING id",
    )
    .bind(job)
    .bind(lease)
    .bind(provider)
    .bind(units)
    .fetch_one(db)
    .await?;
    Ok(json!({"reservation_id":id,"reserved_units":units}))
}

async fn active_rerank(db: &mut PgConnection, lease: &Lease, job: Uuid) -> Result<Uuid> {
    sqlx::query_scalar(
        "SELECT r.id FROM zenv.match_runs r JOIN zenv.candidates c ON c.id=r.candidate_id
        JOIN zenv.profile_versions v ON v.id=r.profile_id
        WHERE r.job_id=$1 AND c.id=$2 AND r.invalidated_at IS NULL
           AND r.preference_revision=c.preference_revision AND v.revision=c.profile_revision",
    )
    .bind(job)
    .bind(lease.candidate_id)
    .fetch_optional(db)
    .await?
    .ok_or_else(stale)
}

#[derive(Serialize, FromRow)]
struct RerankCandidate {
    id: Uuid,
    result_type: String,
    company_evidence_id: Uuid,
    work_evidence_id: Uuid,
    company_excerpt: String,
    work_terms: Vec<String>,
}

async fn rerank_packet(db: &mut PgConnection, run: Uuid) -> Result<Vec<RerankCandidate>> {
    let mut packet: Vec<RerankCandidate> = sqlx::query_as("SELECT m.id,m.result_type,m.company_evidence_id,m.work_evidence_id,
        left(e.excerpt,400) AS company_excerpt, ARRAY(SELECT jsonb_array_elements_text(m.feature_values->'overlap_tags')) AS work_terms
        FROM zenv.match_items m JOIN zenv.evidence e ON e.id=m.company_evidence_id JOIN zenv.evidence w ON w.id=m.work_evidence_id
        WHERE m.match_run_id=$1 AND e.verification_state='verified' AND w.verification_state='verified' AND w.github_connection_id IS NULL
          AND NOT EXISTS(SELECT FROM zenv.evidence newer WHERE newer.supersedes_id=e.id)
        ORDER BY m.baseline_score DESC,m.id LIMIT 10").bind(run).fetch_all(db).await?;
    let allowed: BTreeSet<_> = crate::sources::WORK_TERMS
        .iter()
        .map(|(tag, _)| *tag)
        .collect();
    packet.retain_mut(|candidate| {
        candidate
            .work_terms
            .retain(|tag| allowed.contains(tag.as_str()));
        !candidate.work_terms.is_empty()
    });
    Ok(packet)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Judgment {
    match_id: Uuid,
    company_evidence_id: Uuid,
    work_evidence_id: Uuid,
    label: String,
    supported_term: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Proposed {
    evidence_id: Uuid,
    claim_type: String,
    statement: String,
    excerpt: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Finish {
    lease_id: Uuid,
    status: String,
    actual_units: Option<i32>,
    #[serde(default)]
    proposals: Vec<Proposed>,
    #[serde(default)]
    judgments: Vec<Judgment>,
}

pub(crate) async fn finish(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Body(input): Body<Finish>,
) -> Result<Json<Value>> {
    let worker = worker(&headers)?;
    let id = db::id(&id)?;
    let mut tx = state.db.begin().await?;
    let lease = leased(&mut tx, id, input.lease_id, worker).await?;
    if !matches!(
        input.status.as_str(),
        "succeeded" | "succeeded_with_fallback" | "failed" | "retry"
    ) || input.proposals.len() > 30
    {
        return Err(ApiError::invalid(
            "status",
            "Supply a supported job outcome and a bounded result.",
        ));
    }
    let mut status = input.status.as_str();
    let mut result = None;
    let mut reason = None;
    if status == "retry" && lease.attempt < 3 {
        let updated = sqlx::query("UPDATE zenv.jobs SET state='queued', retry_at=now() + interval '30 seconds', reason='transient_provider_failure',
            lease_id=NULL,lease_expires_at=NULL,worker_id=NULL WHERE id=$1 AND lease_expires_at > clock_timestamp()")
            .bind(id).execute(&mut *tx).await?.rows_affected();
        if updated != 1 {
            return Err(stale());
        }
        tx.commit().await?;
        return Ok(Json(json!({"state":"queued"})));
    }
    if lease.kind == "profile_extraction" {
        let packet = active_packet(&mut tx, &lease, id).await?;
        let mut valid = status == "succeeded" && !input.proposals.is_empty();
        let mut unique = BTreeSet::new();
        for proposal in &input.proposals {
            let excerpt: Option<String> = sqlx::query_scalar(
                "SELECT sanitized_excerpt FROM zenv.extraction_passages
                WHERE id=$1 AND extraction_id=$2 AND approval IN ('public_or_resume','approved')",
            )
            .bind(proposal.evidence_id)
            .bind(packet)
            .fetch_optional(&mut *tx)
            .await?;
            valid &= unique.insert(proposal.evidence_id)
                && matches!(proposal.claim_type.as_str(), "project" | "skill" | "task")
                && !proposal.statement.trim().is_empty()
                && proposal.statement.len() <= 500
                && excerpt.is_some_and(|excerpt| {
                    excerpt == proposal.excerpt && excerpt.contains(&proposal.statement)
                });
        }
        if let Some(units) = input.actual_units {
            let recorded = sqlx::query("UPDATE zenv.provider_usage SET actual_units=$3
                WHERE job_id=$1 AND lease_id=$2 AND provider='bedrock' AND $3 BETWEEN 0 AND reserved_units")
                .bind(id).bind(input.lease_id).bind(units).execute(&mut *tx).await?.rows_affected();
            if recorded != 1 {
                return Err(ApiError::invalid(
                    "actual_units",
                    "Report usage within this lease’s reservation.",
                ));
            }
        } else {
            valid = false;
        }
        if valid {
            for proposal in input.proposals {
                sqlx::query("INSERT INTO zenv.profile_proposals (passage_id,claim_type,statement) VALUES ($1,$2,$3) ON CONFLICT DO NOTHING")
                    .bind(proposal.evidence_id).bind(proposal.claim_type).bind(proposal.statement).execute(&mut *tx).await?;
            }
            sqlx::query("UPDATE zenv.profile_extractions SET state='review_ready' WHERE id=$1")
                .bind(packet)
                .execute(&mut *tx)
                .await?;
        } else {
            extraction::fallback(&mut tx, packet).await?;
            status = "succeeded_with_fallback";
            reason = Some("deterministic_extraction");
        }
        result = Some(packet);
    } else if lease.kind == "match_rerank" {
        let run = active_rerank(&mut tx, &lease, id).await?;
        result = Some(run);
        let mut applied = false;
        if let Some(units) = input.actual_units {
            let recorded = sqlx::query("UPDATE zenv.provider_usage SET actual_units=$3
                WHERE job_id=$1 AND lease_id=$2 AND provider='bedrock' AND $3 BETWEEN 0 AND reserved_units")
                .bind(id).bind(input.lease_id).bind(units).execute(&mut *tx).await?.rows_affected();
            if recorded != 1 {
                return Err(ApiError::invalid(
                    "actual_units",
                    "Report usage within this lease’s reservation.",
                ));
            }
            if status == "succeeded" {
                let candidates = rerank_packet(&mut tx, run).await?;
                let mut seen = BTreeSet::new();
                for judgment in input.judgments {
                    if !seen.insert(judgment.match_id) {
                        continue;
                    }
                    let Some(candidate) = candidates.iter().find(|candidate| {
                        candidate.id == judgment.match_id
                            && candidate.company_evidence_id == judgment.company_evidence_id
                            && candidate.work_evidence_id == judgment.work_evidence_id
                    }) else {
                        continue;
                    };
                    let supported = judgment
                        .supported_term
                        .as_ref()
                        .is_some_and(|term| candidate.work_terms.contains(term));
                    let adjustment: i32 = match judgment.label.as_str() {
                        "strong" if supported => 8,
                        "weak" if supported => -8,
                        "neutral" => 0,
                        _ => continue,
                    };
                    sqlx::query("UPDATE zenv.match_items SET model_adjustment=$3,final_score=least(100,greatest(0,baseline_score+$3))
                        WHERE match_run_id=$1 AND id=$2")
                        .bind(run).bind(judgment.match_id).bind(adjustment).execute(&mut *tx).await?;
                    applied = true;
                }
            }
        }
        if !applied {
            status = "succeeded_with_fallback";
            reason = Some("baseline_ranking");
        }
    } else if lease.kind == "catalog_refresh" {
        if !input.proposals.is_empty()
            || !input.judgments.is_empty()
            || input.actual_units.is_some()
        {
            return Err(ApiError::invalid(
                "body",
                "Catalog refresh results come from the Rust refresh step.",
            ));
        }
        if !lease
            .payload
            .get("refresh")
            .is_some_and(|value| value["status"] == "refreshed")
        {
            status = "succeeded_with_fallback";
            reason = Some("saved_catalog");
        } else if status == "retry" {
            status = "failed";
            reason = Some("attempts_exhausted");
        }
    }
    let updated = sqlx::query(
        "UPDATE zenv.jobs SET state=$2, result_id=$3, reason=$4, finished_at=now(),
        retry_at=NULL, lease_expires_at=NULL WHERE id=$1 AND lease_expires_at > clock_timestamp()",
    )
    .bind(id)
    .bind(status)
    .bind(result)
    .bind(reason)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if updated != 1 {
        return Err(stale());
    }
    tx.commit().await?;
    Ok(Json(
        json!({"state":status,"result_id":result,"reason":reason}),
    ))
}
