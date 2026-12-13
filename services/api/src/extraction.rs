use std::{
    collections::{BTreeMap, BTreeSet},
    sync::LazyLock,
};

use axum::{
    Extension,
    extract::{FromRequest, Multipart, Path, Request, State},
    http::{HeaderMap, StatusCode, header},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{FromRow, PgConnection};
use tokio::sync::Semaphore;
use uuid::Uuid;

use crate::{
    AppState,
    auth::Identity,
    db::{self, Idempotency},
    error::{ApiError, Body, JsonResponse, Result},
    github,
    profile::{Preference, validate_preference},
    sources,
};

const PDF_MAX: usize = 3 * 1024 * 1024;
static PDF_SLOTS: Semaphore = Semaphore::const_new(2);
static SECRET: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(
    r"(?i)(-----BEGIN [^-]+ PRIVATE KEY|gh[pousr]_[A-Za-z0-9_]{16,}|github_pat_[A-Za-z0-9_]{16,}|AKIA[A-Z0-9]{16}|(?:api[_ -]?key|secret|password|access[_ -]?token)\s*[:=]\s*\S+)"
).expect("static secret pattern")
});

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Inputs {
    resume_text: Option<String>,
    portfolio_url: Option<String>,
    #[serde(default)]
    repository_urls: Vec<String>,
    #[serde(default)]
    repository_ids: Vec<Uuid>,
    #[serde(default)]
    repository_files: BTreeMap<Uuid, Vec<String>>,
    #[serde(default)]
    preferences: BTreeMap<String, Preference>,
    expected_preference_revision: Option<i64>,
}
pub(crate) struct Upload(Inputs, Option<Vec<u8>>);

impl FromRequest<AppState> for Upload {
    type Rejection = ApiError;
    async fn from_request(request: Request, state: &AppState) -> Result<Self> {
        let multipart = request
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|kind| kind.starts_with("multipart/form-data"));
        if !multipart {
            let Body(input) = Body::<Inputs>::from_request(request, state).await?;
            return Ok(Self(input, None));
        }
        let mut request = Multipart::from_request(request, state).await.map_err(|_| {
            ApiError::invalid(
                "body",
                "Send multipart form data with input and resume_pdf parts.",
            )
        })?;
        let mut input = None;
        let mut pdf = None;
        while let Some(field) = request
            .next_field()
            .await
            .map_err(|_| ApiError::invalid("body", "Cannot read the multipart request."))?
        {
            match field.name() {
                Some("input") if input.is_none() => {
                    let bytes = field
                        .bytes()
                        .await
                        .map_err(|_| ApiError::invalid("input", "Cannot read extraction input."))?;
                    if bytes.len() > 64 * 1024 {
                        return Err(ApiError::invalid(
                            "input",
                            "Extraction input exceeds 64 KiB.",
                        ));
                    }
                    input =
                        Some(serde_json::from_slice(&bytes).map_err(|_| {
                            ApiError::invalid("input", "Send valid extraction JSON.")
                        })?);
                }
                Some("resume_pdf") if pdf.is_none() => {
                    let bytes = field
                        .bytes()
                        .await
                        .map_err(|_| ApiError::invalid("resume_pdf", "Cannot read the PDF."))?;
                    if bytes.len() > PDF_MAX || !bytes.starts_with(b"%PDF-") {
                        return Err(ApiError::invalid(
                            "resume_pdf",
                            "Upload a text PDF of up to 3 MiB.",
                        ));
                    }
                    pdf = Some(bytes.to_vec());
                }
                _ => {
                    return Err(ApiError::invalid(
                        "body",
                        "Use one input part and one resume_pdf part.",
                    ));
                }
            }
        }
        Ok(Self(input.unwrap_or_default(), pdf))
    }
}

struct Source {
    kind: &'static str,
    url: Option<String>,
    locator: Option<String>,
    repo: Option<i64>,
    connection: Option<Uuid>,
    sha: Option<String>,
    file_kind: Option<&'static str>,
    evidence: Vec<(String, Option<String>)>,
}
impl Source {
    fn new(
        kind: &'static str,
        url: Option<String>,
        evidence: Vec<(String, Option<String>)>,
    ) -> Self {
        Self {
            kind,
            url,
            locator: None,
            repo: None,
            connection: None,
            sha: None,
            file_kind: None,
            evidence,
        }
    }
    fn repo(document: github::RepoText) -> Self {
        let kind = if document.connection.is_some() {
            "github_private"
        } else {
            "github_public"
        };
        let mut source = Self::new(kind, document.url, passages(&document.text));
        source.locator = Some(document.locator);
        source.connection = document.connection;
        source.repo = Some(document.repo);
        source.sha = Some(document.sha);
        source.file_kind = Some(document.file_kind);
        source
    }
}
fn passages(text: &str) -> Vec<(String, Option<String>)> {
    text.lines()
        .take(200)
        .filter_map(|line| {
            let line = line.trim();
            if line.is_empty() || line.starts_with('!') || SECRET.is_match(line) {
                return None;
            }
            Some((line.chars().take(700).collect(), None))
        })
        .collect()
}
async fn pdf_text(bytes: Vec<u8>) -> Result<Vec<(String, Option<String>)>> {
    let permit = PDF_SLOTS.try_acquire().map_err(|_| {
        ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "pdf_busy",
            "PDF processing is busy. Try again shortly.",
        )
    })?;
    let extracted = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let document = lopdf::Document::load_mem(&bytes).ok()?;
        let pages = document.get_pages();
        if pages.is_empty() || pages.len() > 15 {
            return None;
        }
        let mut result = Vec::new();
        for number in pages.keys() {
            if let Ok(text) = document.extract_text_with_limit(&[*number], 1024 * 1024) {
                result.extend(
                    passages(&text)
                        .into_iter()
                        .take(50)
                        .map(|(line, _)| (line, Some(format!("Page {number}")))),
                );
            }
        }
        (!result.is_empty()).then_some(result)
    })
    .await
    .map_err(|_| ApiError::unavailable())?;
    extracted.ok_or_else(|| {
        ApiError::invalid(
            "resume_pdf",
            "Couldn’t read text from this PDF. Paste the résumé text instead.",
        )
    })
}

pub(crate) async fn start(
    State(state): State<AppState>,
    Extension(identity): Extension<Identity>,
    headers: HeaderMap,
    Upload(mut input, pdf): Upload,
) -> Result<JsonResponse> {
    let pdf_hash = pdf.as_ref().map(|pdf| format!("{:x}", Sha256::digest(pdf)));
    let request = Idempotency::new(&headers, "profile_extraction", &(&input, pdf_hash))?;
    if input.repository_urls.len() + input.repository_ids.len() > 3 {
        return Err(ApiError::invalid(
            "repositories",
            "Choose up to three repositories.",
        ));
    }
    if input.repository_ids.iter().collect::<BTreeSet<_>>().len() != input.repository_ids.len() {
        return Err(ApiError::invalid(
            "repository_ids",
            "Choose each repository only once.",
        ));
    }
    for (repo, files) in &input.repository_files {
        if !input.repository_ids.contains(repo)
            || files.len() > 2
            || files.iter().any(|file| !github::allowed_file(file))
            || files.iter().collect::<BTreeSet<_>>().len() != files.len()
        {
            return Err(ApiError::invalid(
                "repository_files",
                "Select up to two documentation or manifest files per repository.",
            ));
        }
    }
    let repo_urls = input
        .repository_urls
        .iter()
        .map(|url| github::public_repo(url))
        .collect::<Result<Vec<_>>>()?;
    let portfolio = input
        .portfolio_url
        .as_deref()
        .map(sources::public_url)
        .transpose()?;
    if let Some(text) = &input.resume_text {
        db::bounded_text(text, 40_000, "resume_text")?;
    }
    if pdf.is_some() && input.resume_text.is_some() {
        return Err(ApiError::invalid(
            "resume_text",
            "Choose a PDF or pasted text.",
        ));
    }
    if pdf.is_none()
        && input.resume_text.is_none()
        && repo_urls.is_empty()
        && input.repository_ids.is_empty()
        && portfolio.is_none()
    {
        return Err(ApiError::invalid(
            "sources",
            "Add a résumé, repository, or portfolio URL.",
        ));
    }
    for (key, entry) in &mut input.preferences {
        validate_preference(key, entry)?;
    }

    let mut access = state.db.begin().await?;
    let owner = db::candidate(&mut access, identity, false).await?;
    owner.active()?;
    if let Some(response) = request.replay(&mut access, owner.id).await? {
        return Ok(response);
    }
    access.commit().await?;

    let mut extracted = Vec::new();
    if let Some(pdf) = pdf {
        extracted.push(Source::new("resume_pdf", None, pdf_text(pdf).await?));
    }
    if let Some(text) = input.resume_text {
        extracted.push(Source::new("resume_text", None, passages(&text)));
    }
    for (account, name) in repo_urls {
        match github::read_public(&account, &name).await {
            Ok(document) => extracted.push(Source::repo(document)),
            Err(_) => extracted.push(Source::new(
                "github_public",
                Some(format!("https://github.com/{account}/{name}")),
                Vec::new(),
            )),
        }
    }
    if let Some(url) = portfolio {
        let source = match sources::fetch_public(url.clone()).await {
            Ok((final_url, content)) => Source::new(
                "portfolio",
                Some(final_url.to_string()),
                sources::visible_sections(&content)
                    .into_iter()
                    .filter(|line| !SECRET.is_match(line))
                    .map(|line| (line, None))
                    .collect(),
            ),
            Err(_) => Source::new("portfolio", Some(url.to_string()), Vec::new()),
        };
        extracted.push(source);
    }

    let mut tx = state.db.begin().await?;
    let owner = db::candidate(&mut tx, identity, true).await?;
    owner.active()?;
    if let Some(response) = request.replay(&mut tx, owner.id).await? {
        return Ok(response);
    }
    if !input.preferences.is_empty() {
        if input.expected_preference_revision != Some(owner.preference_revision) {
            return Err(ApiError::conflict(owner.preference_revision));
        }
        let revision = owner.preference_revision + 1;
        for (key, entry) in &input.preferences {
            crate::profile::write_preference(&mut tx, owner.id, key, entry, revision).await?;
        }
        sqlx::query("UPDATE zenv.candidates SET preference_revision = $2 WHERE id = $1")
            .bind(owner.id)
            .bind(revision)
            .execute(&mut *tx)
            .await?;
    }
    for repo in input.repository_ids {
        let files = input.repository_files.remove(&repo).unwrap_or_default();
        extracted.extend(
            github::read_selected(&mut tx, owner.id, repo, &files)
                .await?
                .into_iter()
                .map(Source::repo),
        );
    }
    let has_private = extracted.iter().any(|source| source.connection.is_some());
    let selected: Vec<_> = extracted
        .iter()
        .filter_map(|source| source.connection.and(source.repo))
        .collect();
    github::exclude_deselected(&mut tx, owner.id, &selected).await?;
    let revision: i64 = sqlx::query_scalar(
        "UPDATE zenv.candidates SET source_revision = source_revision + 1 WHERE id = $1 RETURNING source_revision"
    ).bind(owner.id).fetch_one(&mut *tx).await?;
    sqlx::query(
        "UPDATE zenv.jobs SET state = 'superseded', finished_at = now() WHERE candidate_id = $1
        AND kind = 'profile_extraction' AND state IN ('queued','running')",
    )
    .bind(owner.id)
    .execute(&mut *tx)
    .await?;
    // Confirmed evidence owns an independent copy, so an outdated packet can be removed.
    sqlx::query("DELETE FROM zenv.profile_extractions WHERE candidate_id = $1")
        .bind(owner.id)
        .execute(&mut *tx)
        .await?;
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO zenv.profile_extractions (candidate_id, revision, state) VALUES ($1,$2,$3) RETURNING id"
    ).bind(owner.id).bind(revision).bind(if has_private {"awaiting_approval"} else {"queued"}).fetch_one(&mut *tx).await?;
    for source in extracted {
        let approval = if source.connection.is_some() {
            "pending"
        } else {
            "public_or_resume"
        };
        let source_id: Uuid = sqlx::query_scalar(
            "INSERT INTO zenv.extraction_sources (candidate_id, extraction_id, kind, locator, public_url, connection_id, github_repo_id, commit_sha, state, file_kind)
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10) RETURNING id"
        ).bind(owner.id).bind(id).bind(source.kind).bind(source.locator).bind(source.url).bind(source.connection).bind(source.repo).bind(source.sha)
            .bind(if source.evidence.is_empty() {"unavailable"} else {"available"}).bind(source.file_kind).fetch_one(&mut *tx).await?;
        let mut unique = BTreeSet::new();
        let selected = source
            .evidence
            .into_iter()
            .filter_map(|(excerpt, locator)| {
                let tags = sources::work_tags(&excerpt);
                (!tags.is_empty() && unique.insert(tags.clone()))
                    .then_some((excerpt, locator, tags))
            })
            .take(5);
        for (excerpt, locator, tags) in selected {
            let sanitized = format!("Technical concepts include {}.", tags.join(", "));
            sqlx::query(
                "INSERT INTO zenv.extraction_passages (candidate_id, extraction_id, source_id, excerpt, sanitized_excerpt, locator, tags, approval)
                 VALUES ($1,$2,$3,$4,$5,$6,$7,$8)"
            ).bind(owner.id).bind(id).bind(source_id).bind(&excerpt).bind(sanitized).bind(locator).bind(tags).bind(approval).execute(&mut *tx).await?;
        }
    }
    let job = if has_private {
        db::completed_job(&mut tx, owner.id, "profile_extraction", revision, Some(id)).await?
    } else {
        publish_or_queue(&mut tx, owner.id, id, revision).await?
    };
    set_job(&mut tx, id, job).await?;
    let response = request
        .save(
            &mut tx,
            owner.id,
            StatusCode::ACCEPTED,
            json!({"job_id":job, "extraction_id":id, "source_revision":revision}),
        )
        .await?;
    tx.commit().await?;
    Ok(response)
}

async fn set_job(db: &mut PgConnection, extraction: Uuid, job: Uuid) -> Result<()> {
    sqlx::query("UPDATE zenv.profile_extractions SET job_id = $2 WHERE id = $1")
        .bind(extraction)
        .bind(job)
        .execute(db)
        .await?;
    Ok(())
}
async fn publish_or_queue(
    db: &mut PgConnection,
    owner: Uuid,
    extraction: Uuid,
    revision: i64,
) -> Result<Uuid> {
    if crate::jobs::enabled() {
        let job = sqlx::query_scalar("INSERT INTO zenv.jobs (candidate_id, kind, state, input_revision, payload)
            VALUES ($1, 'profile_extraction', 'queued', $2, jsonb_build_object('extraction_id', $3::uuid)) RETURNING id")
            .bind(owner).bind(revision).bind(extraction).fetch_one(db).await?;
        return Ok(job);
    }
    fallback(db, extraction).await?;
    db::completed_job(db, owner, "profile_extraction", revision, Some(extraction)).await
}
pub(crate) async fn fallback(db: &mut PgConnection, extraction: Uuid) -> Result<()> {
    sqlx::query("INSERT INTO zenv.profile_proposals (passage_id, claim_type, statement)
        SELECT p.id, 'skill', 'Review experience with ' || array_to_string(p.tags, ', ') || '.'
        FROM zenv.extraction_passages p WHERE p.extraction_id = $1 AND p.approval IN ('public_or_resume','approved') ON CONFLICT DO NOTHING")
        .bind(extraction).execute(&mut *db).await?;
    sqlx::query("UPDATE zenv.profile_extractions SET state = 'review_ready' WHERE id = $1 AND expires_at > now()")
        .bind(extraction).execute(db).await?;
    Ok(())
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Approval {
    expected_source_revision: i64,
    approved_excerpt_ids: Vec<Uuid>,
}

pub(crate) async fn approve(
    State(state): State<AppState>,
    Extension(identity): Extension<Identity>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Body(input): Body<Approval>,
) -> Result<JsonResponse> {
    let id = db::id(&id)?;
    let request = Idempotency::new(&headers, format!("extraction_approval/{id}"), &input)?;
    let mut tx = state.db.begin().await?;
    let owner = db::candidate(&mut tx, identity, true).await?;
    owner.active()?;
    if let Some(response) = request.replay(&mut tx, owner.id).await? {
        return Ok(response);
    }
    let (revision, state): (i64, String) = sqlx::query_as(
        "SELECT revision, state FROM zenv.profile_extractions WHERE id = $1 AND candidate_id = $2 AND expires_at > now()"
    ).bind(id).bind(owner.id).fetch_optional(&mut *tx).await?.ok_or_else(ApiError::not_found)?;
    if input.expected_source_revision != revision || state != "awaiting_approval" {
        return Err(ApiError::conflict(revision));
    }
    let distinct: BTreeSet<_> = input.approved_excerpt_ids.iter().collect();
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM zenv.extraction_passages WHERE extraction_id = $1 AND candidate_id = $2
        AND approval = 'pending' AND id = ANY($3)")
        .bind(id).bind(owner.id).bind(&input.approved_excerpt_ids).fetch_one(&mut *tx).await?;
    if count as usize != distinct.len() || distinct.len() != input.approved_excerpt_ids.len() {
        return Err(ApiError::invalid(
            "approved_excerpt_ids",
            "Select excerpts from this exact preview.",
        ));
    }
    sqlx::query("UPDATE zenv.extraction_passages SET approval = CASE WHEN id = ANY($2) THEN 'approved' ELSE 'excluded' END
        WHERE extraction_id = $1 AND approval = 'pending'")
        .bind(id).bind(&input.approved_excerpt_ids).execute(&mut *tx).await?;
    sqlx::query("UPDATE zenv.profile_extractions SET state = 'queued' WHERE id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    let job = publish_or_queue(&mut tx, owner.id, id, revision).await?;
    set_job(&mut tx, id, job).await?;
    let response = request
        .save(
            &mut tx,
            owner.id,
            StatusCode::ACCEPTED,
            json!({"job_id":job,"extraction_id":id,"source_revision":revision}),
        )
        .await?;
    tx.commit().await?;
    Ok(response)
}

pub(crate) async fn review(db: &mut PgConnection, owner: Uuid, view: &mut Value) -> Result<()> {
    let summary: Option<(Uuid, Value)> = sqlx::query_as("SELECT id,
        jsonb_build_object('id',id,'source_revision',revision,'state',state,'job_id',job_id,'created_at',created_at,'expires_at',expires_at,
            'sources',coalesce((SELECT jsonb_agg(jsonb_build_object('id',s.id,'kind',s.kind,'state',s.state,'url',s.public_url))
                FROM zenv.extraction_sources s WHERE s.extraction_id = x.id), '[]'::jsonb),
            'private_preview',coalesce((SELECT jsonb_agg(jsonb_build_object('id',p.id,'excerpt',p.sanitized_excerpt))
                FROM zenv.extraction_passages p WHERE p.extraction_id = x.id AND p.approval = 'pending'), '[]'::jsonb))
        FROM zenv.profile_extractions x WHERE candidate_id = $1 AND expires_at > now() ORDER BY revision DESC LIMIT 1")
        .bind(owner).fetch_optional(&mut *db).await?;
    let Some((id, summary)) = summary else {
        return Ok(());
    };
    view["latest_extraction"] = summary;
    view["proposed_claims"] = json!(sqlx::query_scalar::<_,Value>(
        "SELECT jsonb_build_object('id',p.id,'claim_type',p.claim_type,'statement',p.statement,'tags',e.tags,'ownership','needs_confirmation',
            'source',jsonb_build_object('id',s.id,'kind',s.kind,'url',s.public_url,'locator',coalesce(e.locator,s.locator),
              'excerpt',CASE WHEN s.kind = 'github_private' THEN e.sanitized_excerpt ELSE e.excerpt END))
         FROM zenv.profile_proposals p JOIN zenv.extraction_passages e ON e.id = p.passage_id
         JOIN zenv.extraction_sources s ON s.id = e.source_id WHERE e.candidate_id = $1 AND e.extraction_id = $2
           AND e.approval IN ('public_or_resume','approved') ORDER BY p.created_at,p.id"
    ).bind(owner).bind(id).fetch_all(db).await?);
    Ok(())
}

#[derive(FromRow)]
pub(crate) struct Provenance {
    pub(crate) source_kind: String,
    pub(crate) excerpt: String,
    pub(crate) locator: Option<String>,
    pub(crate) public_url: Option<String>,
    pub(crate) connection_id: Option<Uuid>,
    pub(crate) github_repo_id: Option<i64>,
}

pub(crate) async fn provenance(
    db: &mut PgConnection,
    owner: Uuid,
    proposal: Uuid,
    revision: Option<i64>,
) -> Result<Provenance> {
    let current: i64 =
        sqlx::query_scalar("SELECT source_revision FROM zenv.candidates WHERE id = $1")
            .bind(owner)
            .fetch_one(&mut *db)
            .await?;
    if revision != Some(current) {
        return Err(ApiError::conflict(current));
    }
    sqlx::query_as("SELECT s.kind AS source_kind,
        CASE WHEN s.kind = 'github_private' THEN e.sanitized_excerpt ELSE e.excerpt END AS excerpt,
        coalesce(e.locator,s.locator) AS locator,s.public_url,s.connection_id,s.github_repo_id
        FROM zenv.profile_proposals p JOIN zenv.extraction_passages e ON e.id = p.passage_id
        JOIN zenv.extraction_sources s ON s.id = e.source_id JOIN zenv.profile_extractions x ON x.id = e.extraction_id
        WHERE p.id = $1 AND e.candidate_id = $2 AND x.revision = $3 AND x.state = 'review_ready' AND x.expires_at > now()
            AND e.approval IN ('public_or_resume','approved')"
    ).bind(proposal).bind(owner).bind(current).fetch_optional(db).await?.ok_or_else(ApiError::not_found)
}
