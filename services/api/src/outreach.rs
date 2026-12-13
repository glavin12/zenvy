use axum::{
    Extension, Json,
    extract::{Path, Query, State, rejection::QueryRejection},
    http::{HeaderMap, StatusCode},
};
use chrono::{DateTime, Days, Utc};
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

#[derive(Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum Recipient {
    WorkEmail { address: String },
    PublicContact { contact_id: Uuid },
    OfficialApplication { role_id: Uuid },
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DraftInput {
    match_id: Uuid,
    recipient: Recipient,
    evidence_ids: Vec<Uuid>,
}

#[derive(FromRow)]
struct Sources {
    company_id: Uuid,
    company_name: String,
    company_evidence_id: Uuid,
    work_evidence_id: Uuid,
    company_claim: String,
    work_claim: String,
    profile_revision: i64,
    preference_revision: i64,
    company_usable: bool,
    selected_role_id: Option<Uuid>,
}

fn work_email(value: &str) -> bool {
    let Some((local, domain)) = value.split_once('@') else {
        return false;
    };
    value.len() <= 254
        && !local.is_empty()
        && local.len() <= 64
        && local
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b".!#$%&'*+-/=?^_`{|}~".contains(&byte))
        && domain.contains('.')
        && domain.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
}

async fn recipient_snapshot(
    db: &mut PgConnection,
    recipient: Recipient,
    sources: &Sources,
) -> Result<Value> {
    match recipient {
        Recipient::WorkEmail { address } => {
            if !work_email(&address) {
                return Err(ApiError::invalid(
                    "recipient",
                    "Enter a work email address.",
                ));
            }
            Ok(json!({"channel": "email", "address": address, "provenance": "user_supplied"}))
        }
        Recipient::OfficialApplication { role_id } => {
            if sources.selected_role_id != Some(role_id) {
                return Err(ApiError::invalid(
                    "recipient",
                    "Select the advertised role from this match.",
                ));
            }
            let role: Option<(String, Uuid)> = sqlx::query_as(
                "SELECT apply_url,evidence_id FROM zenv.roles WHERE id=$1 AND company_id=$2 AND state='open' AND evidence_id=$3"
            ).bind(role_id).bind(sources.company_id).bind(sources.company_evidence_id).fetch_optional(db).await?;
            let Some((url, evidence_id)) = role else {
                return Err(ApiError::invalid(
                    "recipient",
                    "Refresh the match to use the current application route.",
                ));
            };
            let url = crate::sources::public_url(&url)?;
            Ok(
                json!({"channel":"url","address":url.as_str(),"provenance":"official","role_id":role_id,"evidence_id":evidence_id}),
            )
        }
        Recipient::PublicContact { contact_id } => {
            let contact: Option<(String, String, String, Uuid)> = sqlx::query_as(
                "SELECT c.channel, c.address, c.purpose, c.evidence_id
                 FROM zenv.contacts c JOIN zenv.evidence e ON e.id = c.evidence_id
                 WHERE c.id = $1 AND c.company_id = $2 AND c.provenance = 'public' AND c.suppressed_at IS NULL
                   AND e.scope = 'public' AND e.verification_state = 'verified'
                   AND NOT EXISTS (SELECT FROM zenv.evidence newer WHERE newer.supersedes_id = e.id)"
            ).bind(contact_id).bind(sources.company_id).fetch_optional(db).await?;
            let Some((channel, address, purpose, evidence)) = contact else {
                return Err(ApiError::invalid(
                    "recipient",
                    "Select a current public route for this company.",
                ));
            };
            let usable = (channel == "email" && work_email(&address))
                || (purpose == "applications"
                    && channel == "url"
                    && reqwest::Url::parse(&address).is_ok_and(|url| {
                        url.scheme() == "https"
                            && url.username().is_empty()
                            && url.password().is_none()
                    }));
            if !usable {
                return Err(ApiError::invalid(
                    "recipient",
                    "Select a published work email or official application form.",
                ));
            }
            Ok(
                json!({"channel": channel, "address": address, "provenance": "public",
                "contact_id": contact_id, "evidence_id": evidence}),
            )
        }
    }
}

async fn view(db: &mut PgConnection, owner: Uuid, outreach: Uuid) -> Result<Value> {
    sqlx::query_scalar(
        "SELECT jsonb_build_object('id', o.id, 'match_id', o.match_id, 'recipient', o.recipient,
            'status', o.status, 'revision', o.revision, 'sent_at', o.sent_at, 'replied_at', o.replied_at, 'closed_at', o.closed_at,
            'due_at', o.due_at, 'created_at', o.created_at, 'draft', jsonb_build_object('subject', d.subject, 'body', d.body,
            'revision', d.revision, 'preference_revision', d.preference_revision, 'evidence_ids', ARRAY[d.company_evidence_id, d.work_evidence_id],
            'company_evidence_available', e.verification_state = 'verified' AND NOT EXISTS
                (SELECT FROM zenv.evidence newer WHERE newer.supersedes_id = e.id)))
         FROM zenv.outreach o
         JOIN LATERAL (SELECT * FROM zenv.outreach_drafts d WHERE d.outreach_id = o.id AND d.candidate_id = o.candidate_id
                       ORDER BY revision DESC LIMIT 1) d ON true
         JOIN zenv.evidence e ON e.id = d.company_evidence_id
         WHERE o.candidate_id = $1 AND o.id = $2"
    ).bind(owner).bind(outreach).fetch_optional(db).await?.ok_or_else(ApiError::not_found)
}

pub(crate) async fn create(
    State(state): State<AppState>,
    Extension(identity): Extension<Identity>,
    headers: HeaderMap,
    Body(input): Body<DraftInput>,
) -> Result<JsonResponse> {
    let request = Idempotency::new(&headers, "outreach", &input)?;
    let mut tx = state.db.begin().await?;
    let owner = db::candidate(&mut tx, identity, true).await?;
    owner.active()?;
    if let Some(response) = request.replay(&mut tx, owner.id).await? {
        return Ok(response);
    }
    let sources: Sources = sqlx::query_as(
        "SELECT m.company_id, c.canonical_name AS company_name, m.company_evidence_id, m.work_evidence_id,
            ce.claim AS company_claim, we.claim AS work_claim, p.revision AS profile_revision, r.preference_revision,
            m.selected_role_id, (ce.verification_state = 'verified' AND we.verification_state = 'verified' AND NOT EXISTS
                (SELECT FROM zenv.evidence newer WHERE newer.supersedes_id = ce.id)) AS company_usable
         FROM zenv.match_items m JOIN zenv.companies c ON c.id = m.company_id
         JOIN zenv.match_runs r ON r.id = m.match_run_id JOIN zenv.profile_versions p ON p.id = r.profile_id
         JOIN zenv.evidence ce ON ce.id = m.company_evidence_id JOIN zenv.evidence we ON we.id = m.work_evidence_id
         WHERE m.id = $1 AND m.candidate_id = $2 AND r.invalidated_at IS NULL"
    ).bind(input.match_id).bind(owner.id).fetch_optional(&mut *tx).await?.ok_or_else(ApiError::not_found)?;
    if sources.profile_revision != owner.profile_revision {
        return Err(ApiError::conflict(owner.profile_revision));
    }
    if sources.preference_revision != owner.preference_revision {
        return Err(ApiError::conflict(owner.preference_revision));
    }
    if !sources.company_usable
        || input.evidence_ids.len() != 2
        || !input.evidence_ids.contains(&sources.company_evidence_id)
        || !input.evidence_ids.contains(&sources.work_evidence_id)
    {
        return Err(ApiError::invalid(
            "evidence_ids",
            "Approve one currently verified company fact and the confirmed work example from this match.",
        ));
    }
    let recipient = recipient_snapshot(&mut tx, input.recipient, &sources).await?;
    let company_name = sources
        .company_name
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let subject = format!("Exploring opportunities with {company_name}");
    let body = if recipient["channel"] == "url" {
        format!(
            "I’m interested in contributing to {company_name}. {}\n\n{}\n\nI’d welcome the opportunity to discuss how this work could help your team.",
            sources.company_claim, sources.work_claim
        )
    } else {
        format!(
            "Hi {company_name} team,\n\nI’m interested in your work. {}\n\n{}\n\nWould you be open to a short conversation about where that experience could be useful?\n\nThanks",
            sources.company_claim, sources.work_claim
        )
    };

    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO zenv.outreach (candidate_id, match_id, recipient) VALUES ($1, $2, $3) RETURNING id"
    ).bind(owner.id).bind(input.match_id).bind(recipient).fetch_one(&mut *tx).await?;
    sqlx::query(
        "INSERT INTO zenv.outreach_drafts (candidate_id, outreach_id, revision, preference_revision, subject, body,
          company_evidence_id, work_evidence_id) VALUES ($1, $2, 1, $3, $4, $5, $6, $7)"
    ).bind(owner.id).bind(id).bind(sources.preference_revision).bind(subject).bind(body)
        .bind(sources.company_evidence_id).bind(sources.work_evidence_id).execute(&mut *tx).await?;
    let result = view(&mut tx, owner.id, id).await?;
    let response = request
        .save(&mut tx, owner.id, StatusCode::CREATED, result)
        .await?;
    tx.commit().await?;
    Ok(response)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct EditDraft {
    expected_revision: i64,
    subject: String,
    body: String,
}

#[derive(FromRow)]
struct Attempt {
    revision: i64,
    status: String,
    sent_at: Option<DateTime<Utc>>,
    replied_at: Option<DateTime<Utc>>,
    closed_at: Option<DateTime<Utc>>,
}

async fn attempt(
    db: &mut PgConnection,
    owner: Uuid,
    id: Uuid,
    expected_revision: i64,
) -> Result<Attempt> {
    let attempt: Attempt = sqlx::query_as("SELECT revision, status, sent_at, replied_at, closed_at FROM zenv.outreach WHERE candidate_id = $1 AND id = $2")
        .bind(owner).bind(id).fetch_optional(db).await?.ok_or_else(ApiError::not_found)?;
    if expected_revision != attempt.revision {
        return Err(ApiError::conflict(attempt.revision));
    }
    Ok(attempt)
}

pub(crate) async fn edit(
    State(state): State<AppState>,
    Extension(identity): Extension<Identity>,
    Path(id): Path<String>,
    Body(input): Body<EditDraft>,
) -> Result<Json<Value>> {
    let id = db::id(&id)?;
    bounded_text(&input.subject, 250, "subject")?;
    if input.subject.chars().any(char::is_control) {
        return Err(ApiError::invalid(
            "subject",
            "Use a single line for the subject.",
        ));
    }
    bounded_text(&input.body, 12000, "body")?;
    let mut tx = state.db.begin().await?;
    let owner = db::candidate(&mut tx, identity, true).await?;
    owner.active()?;
    let stored = attempt(&mut tx, owner.id, id, input.expected_revision).await?;
    let revision = stored.revision + 1;
    sqlx::query(
        "INSERT INTO zenv.outreach_drafts (candidate_id, outreach_id, revision, preference_revision, subject, body,
           company_evidence_id, work_evidence_id)
         SELECT candidate_id, outreach_id, $3, preference_revision, $4, $5, company_evidence_id, work_evidence_id
         FROM zenv.outreach_drafts WHERE candidate_id = $1 AND outreach_id = $2 ORDER BY revision DESC LIMIT 1"
    ).bind(owner.id).bind(id).bind(revision).bind(input.subject).bind(input.body).execute(&mut *tx).await?;
    sqlx::query("UPDATE zenv.outreach SET revision = $3 WHERE candidate_id = $1 AND id = $2")
        .bind(owner.id)
        .bind(id)
        .bind(revision)
        .execute(&mut *tx)
        .await?;
    let result = view(&mut tx, owner.id, id).await?;
    tx.commit().await?;
    Ok(Json(result))
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum EventKind {
    Sent,
    Replied,
    Closed,
    Rescheduled,
}

impl EventKind {
    fn name(self) -> &'static str {
        match self {
            Self::Sent => "sent",
            Self::Replied => "replied",
            Self::Closed => "closed",
            Self::Rescheduled => "rescheduled",
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct EventInput {
    expected_revision: i64,
    kind: EventKind,
    occurred_at: Option<DateTime<Utc>>,
    due_at: Option<DateTime<Utc>>,
}

pub(crate) async fn record_event(
    State(state): State<AppState>,
    Extension(identity): Extension<Identity>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Body(input): Body<EventInput>,
) -> Result<JsonResponse> {
    let id = db::id(&id)?;
    let request = Idempotency::new(&headers, format!("outreach_event/{id}"), &input)?;
    let mut tx = state.db.begin().await?;
    let owner = db::candidate(&mut tx, identity, true).await?;
    owner.active()?;
    if let Some(response) = request.replay(&mut tx, owner.id).await? {
        return Ok(response);
    }
    let mut stored = attempt(&mut tx, owner.id, id, input.expected_revision).await?;
    let now = Utc::now();
    let occurred = input.occurred_at.unwrap_or(now);
    if occurred > now
        || stored.sent_at.is_some_and(|sent| occurred < sent)
        || stored.replied_at.is_some_and(|reply| occurred < reply)
    {
        return Err(ApiError::invalid(
            "occurred_at",
            "Use an event time consistent with the recorded outreach timeline.",
        ));
    }
    let (status, due) = match (input.kind, stored.status.as_str()) {
        (EventKind::Sent, "draft") => {
            stored.sent_at = Some(occurred);
            (
                "sent",
                input
                    .due_at
                    .or_else(|| occurred.checked_add_days(Days::new(7))),
            )
        }
        (EventKind::Replied, "sent") => {
            stored.replied_at = Some(occurred);
            ("replied", None)
        }
        (EventKind::Closed, "draft" | "sent" | "replied") => {
            stored.closed_at = Some(occurred);
            ("closed", None)
        }
        (EventKind::Rescheduled, "sent") => {
            let due = input
                .due_at
                .ok_or_else(|| ApiError::invalid("due_at", "Choose the new follow-up time."))?;
            ("sent", Some(due))
        }
        _ => {
            return Err(ApiError::invalid(
                "kind",
                "This event cannot be recorded in the current outreach state.",
            ));
        }
    };
    if due.is_some_and(|date| date <= occurred) || (due.is_none() && input.due_at.is_some()) {
        return Err(ApiError::invalid(
            "due_at",
            "Choose a follow-up time after the event for an open sent attempt.",
        ));
    }
    let revision = stored.revision + 1;
    sqlx::query(
        "UPDATE zenv.outreach SET revision = $3, status = $4, sent_at = $5, replied_at = $6, closed_at = $7, due_at = $8
         WHERE id = $2 AND candidate_id = $1"
    ).bind(owner.id).bind(id).bind(revision).bind(status).bind(stored.sent_at).bind(stored.replied_at)
        .bind(stored.closed_at).bind(due).execute(&mut *tx).await?;
    sqlx::query(
        "INSERT INTO zenv.outreach_events (candidate_id, outreach_id, revision, kind, occurred_at, due_at)
         VALUES ($1, $2, $3, $4, $5, $6)"
    ).bind(owner.id).bind(id).bind(revision).bind(input.kind.name()).bind(occurred).bind(due).execute(&mut *tx).await?;
    let result = view(&mut tx, owner.id, id).await?;
    let response = request
        .save(&mut tx, owner.id, StatusCode::OK, result)
        .await?;
    tx.commit().await?;
    Ok(response)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct OutreachFilter {
    status: Option<String>,
    due: Option<bool>,
    cursor: Option<Uuid>,
    limit: Option<i64>,
}

pub(crate) async fn list(
    State(state): State<AppState>,
    Extension(identity): Extension<Identity>,
    filter: std::result::Result<Query<OutreachFilter>, QueryRejection>,
) -> Result<Json<Value>> {
    let Query(filter) = filter
        .map_err(|_| ApiError::invalid("query", "Use a valid outreach filter and cursor."))?;
    let limit = filter.limit.unwrap_or(20);
    if !(1..=50).contains(&limit) {
        return Err(ApiError::invalid(
            "limit",
            "Choose a page size from 1 to 50.",
        ));
    }
    if !matches!(
        filter.status.as_deref(),
        None | Some("draft" | "sent" | "replied" | "closed")
    ) {
        return Err(ApiError::invalid(
            "status",
            "Use draft, sent, replied, or closed.",
        ));
    }
    let mut tx = state.db.begin().await?;
    let owner = db::candidate(&mut tx, identity, false).await?;
    owner.active()?;
    let cursor_time: Option<DateTime<Utc>> = if let Some(id) = filter.cursor {
        Some(
            sqlx::query_scalar(
                "SELECT created_at FROM zenv.outreach WHERE id = $1 AND candidate_id = $2",
            )
            .bind(id)
            .bind(owner.id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(ApiError::not_found)?,
        )
    } else {
        None
    };
    let mut items: Vec<Value> = sqlx::query_scalar(
        "SELECT jsonb_build_object('id', o.id, 'match_id', o.match_id, 'company', c.canonical_name, 'recipient', o.recipient,
            'status', o.status, 'revision', o.revision, 'due_at', o.due_at, 'created_at', o.created_at,
            'draft', jsonb_build_object('subject', d.subject, 'body', d.body, 'revision', d.revision,
              'preference_revision', d.preference_revision, 'evidence_ids', ARRAY[d.company_evidence_id, d.work_evidence_id],
              'company_evidence_available', e.verification_state = 'verified' AND NOT EXISTS
                (SELECT FROM zenv.evidence newer WHERE newer.supersedes_id = e.id)))
         FROM zenv.outreach o JOIN zenv.match_items m ON m.id = o.match_id JOIN zenv.companies c ON c.id = m.company_id
         JOIN LATERAL (SELECT * FROM zenv.outreach_drafts d WHERE d.outreach_id = o.id AND d.candidate_id = o.candidate_id
                       ORDER BY revision DESC LIMIT 1) d ON true
         JOIN zenv.evidence e ON e.id = d.company_evidence_id
         WHERE o.candidate_id = $1 AND ($2::text IS NULL OR o.status = $2)
           AND ($3::boolean IS NULL OR $3 = COALESCE(o.due_at <= now(), false))
           AND ($4::timestamptz IS NULL OR (o.created_at, o.id) < ($4, $5::uuid))
         ORDER BY o.created_at DESC, o.id DESC LIMIT $6"
    ).bind(owner.id).bind(filter.status).bind(filter.due).bind(cursor_time).bind(filter.cursor)
        .bind(limit + 1).fetch_all(&mut *tx).await?;
    let next_cursor = if items.len() > limit as usize {
        items.pop();
        items.last().map(|item| item["id"].clone())
    } else {
        None
    };
    tx.commit().await?;
    Ok(Json(json!({"items": items, "next_cursor": next_cursor})))
}
