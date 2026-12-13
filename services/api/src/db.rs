use axum::{
    Extension, Json,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
};
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::{FromRow, PgConnection};
use uuid::Uuid;

use crate::{
    AppState,
    auth::Identity,
    error::{ApiError, JsonResponse, Result},
};

#[derive(FromRow)]
pub(crate) struct Candidate {
    pub id: Uuid,
    pub display_name: Option<String>,
    pub profile_revision: i64,
    pub preference_revision: i64,
    pub deleted: bool,
}

pub(crate) async fn candidate(
    db: &mut PgConnection,
    identity: Identity,
    write: bool,
) -> Result<Candidate> {
    sqlx::query("INSERT INTO zenv.candidates (auth_user_id) VALUES ($1) ON CONFLICT DO NOTHING")
        .bind(identity.0)
        .execute(&mut *db)
        .await?;
    // Lock the candidate across each operation so deletion, preference changes and
    // idempotent retries cannot interleave with publication of new candidate data.
    let lock = if write { "FOR UPDATE" } else { "FOR SHARE" };
    let query = format!(
        "SELECT id, display_name, profile_revision, preference_revision, deleted_at IS NOT NULL AS deleted FROM zenv.candidates WHERE auth_user_id = $1 {lock}"
    );
    Ok(sqlx::query_as(&query)
        .bind(identity.0)
        .fetch_one(db)
        .await?)
}

impl Candidate {
    pub(crate) fn active(&self) -> Result<()> {
        if self.deleted {
            return Err(ApiError::not_found());
        }
        Ok(())
    }
}

pub(crate) fn id(value: &str) -> Result<Uuid> {
    Uuid::parse_str(value).map_err(|_| ApiError::not_found())
}

pub(crate) struct Idempotency {
    key: String,
    operation: String,
    hash: [u8; 32],
}

impl Idempotency {
    pub(crate) fn new(
        headers: &HeaderMap,
        operation: impl Into<String>,
        payload: &impl Serialize,
    ) -> Result<Self> {
        let key = headers
            .get("Idempotency-Key")
            .and_then(|value| value.to_str().ok())
            .filter(|key| {
                (1..=128).contains(&key.len()) && key.bytes().all(|byte| byte.is_ascii_graphic())
            })
            .ok_or_else(|| {
                ApiError::invalid(
                    "Idempotency-Key",
                    "Provide an idempotency key between 1 and 128 visible characters.",
                )
            })?;
        let encoded = serde_json::to_vec(payload)
            .map_err(|_| ApiError::invalid("body", "Cannot encode this request."))?;
        Ok(Self {
            key: key.to_owned(),
            operation: operation.into(),
            hash: Sha256::digest(encoded).into(),
        })
    }

    pub(crate) async fn replay(
        &self,
        db: &mut PgConnection,
        owner: Uuid,
    ) -> Result<Option<JsonResponse>> {
        let row: Option<(Vec<u8>, i16, Value)> = sqlx::query_as(
            "SELECT request_hash, response_status, response_body FROM zenv.idempotency WHERE candidate_id = $1 AND operation = $2 AND key = $3"
        ).bind(owner).bind(&self.operation).bind(&self.key).fetch_optional(db).await?;
        let Some((hash, status, body)) = row else {
            return Ok(None);
        };
        if hash != self.hash {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "idempotency_conflict",
                "The key was used with a different request.",
            ));
        }
        let status = StatusCode::from_u16(status as u16).map_err(|_| ApiError::unavailable())?;
        Ok(Some((status, Json(body))))
    }

    pub(crate) async fn save(
        self,
        db: &mut PgConnection,
        owner: Uuid,
        status: StatusCode,
        body: Value,
    ) -> Result<JsonResponse> {
        sqlx::query("INSERT INTO zenv.idempotency (candidate_id, operation, key, request_hash, response_status, response_body) VALUES ($1, $2, $3, $4, $5, $6)")
            .bind(owner).bind(self.operation).bind(self.key).bind(self.hash.as_slice())
            .bind(status.as_u16() as i16).bind(&body).execute(db).await?;
        Ok((status, Json(body)))
    }
}

pub(crate) async fn completed_job(
    db: &mut PgConnection,
    owner: Uuid,
    kind: &str,
    revision: i64,
    result_id: Option<Uuid>,
) -> Result<Uuid> {
    Ok(sqlx::query_scalar(
        "INSERT INTO zenv.jobs (candidate_id, kind, input_revision, state, result_id, finished_at)
         VALUES ($1, $2, $3, 'succeeded', $4, now()) RETURNING id",
    )
    .bind(owner)
    .bind(kind)
    .bind(revision)
    .bind(result_id)
    .fetch_one(db)
    .await?)
}

pub(crate) async fn get_job(
    State(state): State<AppState>,
    Extension(identity): Extension<Identity>,
    Path(job_id): Path<String>,
) -> Result<Json<Value>> {
    let mut tx = state.db.begin().await?;
    let owner = candidate(&mut tx, identity, false).await?;
    let job = sqlx::query_scalar(
        "SELECT jsonb_build_object('id', id, 'kind', kind, 'state', state, 'result_id', result_id,
          'progress', CASE WHEN finished_at IS NOT NULL THEN 100 ELSE 0 END, 'retry_at', retry_at, 'reason', reason)
         FROM zenv.jobs WHERE candidate_id = $1 AND id = $2 AND (NOT $3 OR kind = 'profile_deletion')"
    ).bind(owner.id).bind(id(&job_id)?).bind(owner.deleted).fetch_optional(&mut *tx).await?.ok_or_else(ApiError::not_found)?;
    tx.commit().await?;
    Ok(Json(job))
}

pub(crate) fn bounded_text(value: &str, max: usize, field: &str) -> Result<()> {
    if value.trim().is_empty()
        || value.chars().count() > max
        || value
            .chars()
            .any(|character| character.is_control() && !matches!(character, '\n' | '\r' | '\t'))
    {
        return Err(ApiError::invalid(
            field,
            "Enter a nonempty value within the field limit.",
        ));
    }
    Ok(())
}

pub(crate) fn tags(values: &mut Vec<String>, field: &str) -> Result<()> {
    if !(1..=10).contains(&values.len()) {
        return Err(ApiError::invalid(field, "Supply between one and ten tags."));
    }
    for tag in &mut *values {
        *tag = tag.trim().to_lowercase();
        if !(1..=50).contains(&tag.len())
            || !tag
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b' ' | b'-' | b'+' | b'#' | b'.'))
        {
            return Err(ApiError::invalid(
                field,
                "Use short descriptive tags such as backend or webhook delivery.",
            ));
        }
    }
    values.sort_unstable();
    values.dedup();
    Ok(())
}
