use std::{env, time::Duration};

use aes_gcm::{
    Aes256Gcm, KeyInit, Nonce,
    aead::{Aead, Payload},
};
use axum::{
    Extension, Json,
    body::Bytes,
    extract::{Query, State, rejection::QueryRejection},
    http::{HeaderMap, StatusCode, header},
    response::IntoResponse,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use chrono::{DateTime, Utc};
use hmac::{Hmac, Mac};
use reqwest::{Client, Url};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgConnection;
use subtle::ConstantTimeEq;
use uuid::Uuid;

use crate::{
    AppState,
    auth::Identity,
    db,
    error::{ApiError, Result},
    sources::limited_body,
};

const API: &str = "https://api.github.com";
const PAGE: usize = 20;

fn client() -> Result<Client> {
    Client::builder()
        .timeout(Duration::from_secs(8))
        .redirect(reqwest::redirect::Policy::none())
        .user_agent("Zenv/0.1")
        .build()
        .map_err(|_| ApiError::unavailable())
}
fn required(name: &str) -> Result<String> {
    env::var(name)
        .ok()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "github_unconfigured",
                "GitHub App access is unavailable.",
            )
        })
}
fn github_error() -> ApiError {
    ApiError::new(
        StatusCode::BAD_GATEWAY,
        "github_unavailable",
        "GitHub could not complete this request.",
    )
}
async fn api<T: DeserializeOwned>(url: Url, token: Option<&str>) -> Result<T> {
    let mut request = client()?
        .get(url)
        .header(header::ACCEPT, "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28");
    if let Some(token) = token {
        request = request.bearer_auth(token);
    }
    let response = request.send().await.map_err(|_| github_error())?;
    if response.status() == StatusCode::NOT_FOUND {
        return Err(ApiError::not_found());
    }
    if !response.status().is_success() {
        return Err(github_error());
    }
    let body = limited_body(response, 512 * 1024).await?;
    serde_json::from_slice(&body).map_err(|_| github_error())
}
fn endpoint(segments: &[&str]) -> Url {
    let mut url = Url::parse(API).expect("fixed GitHub origin");
    url.path_segments_mut().expect("HTTPS URL").extend(segments);
    url
}
fn app_callback() -> Result<String> {
    let callback = required("GITHUB_REDIRECT_URI")?;
    let parsed = Url::parse(&callback).map_err(|_| github_error())?;
    if parsed.scheme() != "https"
        || parsed.path() != "/v1/github/callback"
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err(github_error());
    }
    Ok(callback)
}

#[derive(Serialize, Deserialize)]
struct Tokens {
    access_token: String,
    refresh_token: String,
    expires_in: i64,
}

fn crypt(key: &str) -> Result<Aes256Gcm> {
    let bytes = STANDARD.decode(key).map_err(|_| github_error())?;
    Aes256Gcm::new_from_slice(&bytes).map_err(|_| github_error())
}
fn seal(tokens: &Tokens, owner: Uuid) -> Result<Vec<u8>> {
    let cipher = crypt(&required("GITHUB_TOKEN_KEY")?)?;
    let nonce = Uuid::new_v4();
    let nonce = &nonce.as_bytes()[..12];
    let plaintext = serde_json::to_vec(tokens).map_err(|_| github_error())?;
    let sealed = cipher
        .encrypt(
            Nonce::from_slice(nonce),
            Payload {
                msg: &plaintext,
                aad: owner.as_bytes(),
            },
        )
        .map_err(|_| github_error())?;
    Ok([nonce, &sealed].concat())
}
fn open_token(sealed: &[u8], owner: Uuid) -> Result<Tokens> {
    if sealed.len() < 28 {
        return Err(github_error());
    }
    let cipher = crypt(&required("GITHUB_TOKEN_KEY")?)?;
    let plaintext = cipher
        .decrypt(
            Nonce::from_slice(&sealed[..12]),
            Payload {
                msg: &sealed[12..],
                aad: owner.as_bytes(),
            },
        )
        .map_err(|_| github_error())?;
    serde_json::from_slice(&plaintext).map_err(|_| github_error())
}
async fn exchange(parameters: &[(&str, &str)]) -> Result<Tokens> {
    let id = required("GITHUB_CLIENT_ID")?;
    let secret = required("GITHUB_CLIENT_SECRET")?;
    let base = [
        ("client_id", id.as_str()),
        ("client_secret", secret.as_str()),
    ];
    let form: Vec<_> = base.into_iter().chain(parameters.iter().copied()).collect();
    let response = client()?
        .post("https://github.com/login/oauth/access_token")
        .header(header::ACCEPT, "application/json")
        .form(&form)
        .send()
        .await
        .map_err(|_| github_error())?;
    if !response.status().is_success() {
        return Err(github_error());
    }
    let result: Tokens = serde_json::from_slice(&limited_body(response, 16 * 1024).await?)
        .map_err(|_| github_error())?;
    if result.expires_in <= 0
        || result.expires_in > 24 * 3600
        || result.access_token.is_empty()
        || result.refresh_token.is_empty()
    {
        return Err(github_error());
    }
    Ok(result)
}

pub(crate) async fn connect(
    State(state): State<AppState>,
    Extension(identity): Extension<Identity>,
) -> Result<impl IntoResponse> {
    let callback = app_callback()?;
    let id = required("GITHUB_CLIENT_ID")?;
    required("GITHUB_CLIENT_SECRET")?;
    crypt(&required("GITHUB_TOKEN_KEY")?)?;
    let csrf = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    let mut url =
        Url::parse("https://github.com/login/oauth/authorize").expect("fixed OAuth origin");
    url.query_pairs_mut()
        .append_pair("client_id", &id)
        .append_pair("redirect_uri", &callback)
        .append_pair("state", &csrf);

    let mut tx = state.db.begin().await?;
    let owner = db::candidate(&mut tx, identity, true).await?;
    owner.active()?;
    sqlx::query(
        "DELETE FROM zenv.github_oauth_states WHERE candidate_id = $1 OR expires_at <= now()",
    )
    .bind(owner.id)
    .execute(&mut *tx)
    .await?;
    sqlx::query("INSERT INTO zenv.github_oauth_states (state_hash, candidate_id) VALUES ($1, $2)")
        .bind(Sha256::digest(&csrf).as_slice())
        .bind(owner.id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    let cookie =
        format!("__Host-zenv-github={csrf}; Path=/; Secure; HttpOnly; SameSite=Lax; Max-Age=600");
    Ok((
        [
            (header::SET_COOKIE, cookie),
            (header::CACHE_CONTROL, "private, no-store".to_owned()),
        ],
        Json(json!({"authorization_url": url.as_str()})),
    ))
}

#[derive(Deserialize)]
pub(crate) struct Callback {
    code: String,
    state: String,
}

pub(crate) async fn callback(
    State(state): State<AppState>,
    headers: HeaderMap,
    query: std::result::Result<Query<Callback>, QueryRejection>,
) -> Result<impl IntoResponse> {
    let Query(query) =
        query.map_err(|_| ApiError::invalid("code", "Start the GitHub connection again."))?;
    let csrf = headers
        .get(header::COOKIE)
        .and_then(|value| value.to_str().ok())
        .and_then(|cookies| {
            cookies
                .split(';')
                .find_map(|cookie| cookie.trim().strip_prefix("__Host-zenv-github="))
        });
    if query.state.len() != 64
        || query.code.len() > 160
        || !csrf.is_some_and(|csrf| bool::from(csrf.as_bytes().ct_eq(query.state.as_bytes())))
    {
        return Err(ApiError::invalid(
            "state",
            "Start the GitHub connection again.",
        ));
    }
    let mut tx = state.db.begin().await?;
    let digest = Sha256::digest(&query.state);
    let owner: Uuid = sqlx::query_scalar(
        "SELECT c.id FROM zenv.candidates c JOIN zenv.github_oauth_states s ON s.candidate_id = c.id
         WHERE s.state_hash = $1 AND s.expires_at > now() AND c.deleted_at IS NULL FOR UPDATE OF c"
    ).bind(digest.as_slice()).fetch_optional(&mut *tx).await?.ok_or_else(ApiError::not_found)?;
    let consumed = sqlx::query(
        "DELETE FROM zenv.github_oauth_states WHERE state_hash = $1 AND expires_at > now()",
    )
    .bind(digest.as_slice())
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if consumed != 1 {
        return Err(ApiError::not_found());
    }
    tx.commit().await?;
    let tokens = exchange(&[("code", &query.code), ("redirect_uri", &app_callback()?)]).await?;
    let github: GithubUser = api(endpoint(&["user"]), Some(&tokens.access_token)).await?;

    let mut tx = state.db.begin().await?;
    let active: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM zenv.candidates WHERE id = $1 AND deleted_at IS NULL FOR UPDATE",
    )
    .bind(owner)
    .fetch_optional(&mut *tx)
    .await?;
    if active.is_none() {
        return Err(ApiError::not_found());
    }
    let existing: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM zenv.github_connections WHERE candidate_id = $1 AND github_user_id <> $2",
    )
    .bind(owner)
    .bind(github.id)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some(connection) = existing {
        invalidate(&mut tx, connection).await?;
        sqlx::query("DELETE FROM zenv.github_connections WHERE id = $1")
            .bind(connection)
            .execute(&mut *tx)
            .await?;
    }
    sqlx::query(
        "INSERT INTO zenv.github_connections (candidate_id, github_user_id, encrypted_tokens, access_expires_at)
         VALUES ($1, $2, $3, now() + make_interval(secs => $4))
         ON CONFLICT (candidate_id) DO UPDATE SET encrypted_tokens = excluded.encrypted_tokens,
           access_expires_at = excluded.access_expires_at, revoked_at = NULL"
    ).bind(owner).bind(github.id).bind(seal(&tokens, owner)?).bind(tokens.expires_in as f64).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok((
        [
            (
                header::SET_COOKIE,
                "__Host-zenv-github=; Path=/; Secure; HttpOnly; SameSite=Lax; Max-Age=0",
            ),
            (header::CACHE_CONTROL, "private, no-store"),
        ],
        Json(json!({"connected": true})),
    ))
}

#[derive(Deserialize)]
struct GithubUser {
    id: i64,
}
#[derive(Deserialize)]
struct Repository {
    id: i64,
    full_name: String,
    description: Option<String>,
    private: bool,
    default_branch: String,
}
#[derive(Deserialize)]
struct Installation {
    id: i64,
}
#[derive(Deserialize)]
struct Installations {
    installations: Vec<Installation>,
}
#[derive(Deserialize)]
struct Repositories {
    repositories: Vec<Repository>,
}
#[derive(Deserialize)]
struct Commit {
    sha: String,
}
#[derive(Deserialize)]
struct Readme {
    content: Option<String>,
    encoding: Option<String>,
    #[serde(rename = "type")]
    kind: String,
    path: String,
}

async fn access(db: &mut PgConnection, owner: Uuid) -> Result<(Uuid, String)> {
    let (id, ciphertext, expires): (Uuid, Vec<u8>, DateTime<Utc>) = sqlx::query_as(
        "SELECT id, encrypted_tokens, access_expires_at FROM zenv.github_connections
         WHERE candidate_id = $1 AND revoked_at IS NULL FOR UPDATE",
    )
    .bind(owner)
    .fetch_optional(&mut *db)
    .await?
    .ok_or_else(ApiError::not_found)?;
    let mut tokens = open_token(&ciphertext, owner)?;
    if expires <= Utc::now() + chrono::Duration::minutes(1) {
        tokens = exchange(&[
            ("grant_type", "refresh_token"),
            ("refresh_token", &tokens.refresh_token),
        ])
        .await?;
        sqlx::query("UPDATE zenv.github_connections SET encrypted_tokens = $2, access_expires_at = now() + make_interval(secs => $3) WHERE id = $1")
            .bind(id).bind(seal(&tokens, owner)?).bind(tokens.expires_in as f64).execute(db).await?;
    }
    Ok((id, tokens.access_token))
}

#[derive(Deserialize)]
pub(crate) struct RepoQuery {
    username: Option<String>,
    cursor: Option<String>,
}
fn segment(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 100
        && value != "."
        && value != ".."
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}
fn page(value: &str) -> Result<u16> {
    value
        .parse::<u16>()
        .ok()
        .filter(|value| (1..=100).contains(value))
        .ok_or_else(|| {
            ApiError::invalid("cursor", "Use a repository cursor from the previous page.")
        })
}

pub(crate) async fn repos(
    State(state): State<AppState>,
    Extension(identity): Extension<Identity>,
    query: std::result::Result<Query<RepoQuery>, QueryRejection>,
) -> Result<Json<Value>> {
    let Query(query) = query.map_err(|_| {
        ApiError::invalid("query", "Provide a GitHub username or a repository cursor.")
    })?;
    if let Some(username) = query.username {
        if !segment(&username) || username.len() > 39 {
            return Err(ApiError::invalid(
                "username",
                "Enter a valid GitHub username.",
            ));
        }
        let page = page(query.cursor.as_deref().unwrap_or("1"))?;
        let mut url = endpoint(&["users", &username, "repos"]);
        url.query_pairs_mut()
            .append_pair("per_page", &PAGE.to_string())
            .append_pair("page", &page.to_string())
            .append_pair("sort", "updated");
        let repos: Vec<Repository> = api(url, None).await?;
        let next = (repos.len() == PAGE && page < 100).then(|| (page + 1).to_string());
        let list: Vec<_> = repos
            .into_iter()
            .filter(|repo| !repo.private)
            .map(|repo| {
                json!({"name":repo.full_name, "description":repo.description,
                "url":format!("https://github.com/{}", repo.full_name), "visibility":"public"})
            })
            .collect();
        return Ok(Json(json!({"repositories":list, "next_cursor":next})));
    }

    let (installation_page, repo_page) = query
        .cursor
        .as_deref()
        .unwrap_or("1:1")
        .split_once(':')
        .ok_or_else(|| {
        ApiError::invalid("cursor", "Use a repository cursor from the previous page.")
    })?;
    let (installation_page, repo_page) = (page(installation_page)?, page(repo_page)?);
    let mut tx = state.db.begin().await?;
    let owner = db::candidate(&mut tx, identity, true).await?;
    owner.active()?;
    let (connection, token) = access(&mut tx, owner.id).await?;
    let mut endpoint_url = endpoint(&["user", "installations"]);
    endpoint_url
        .query_pairs_mut()
        .append_pair("per_page", "1")
        .append_pair("page", &installation_page.to_string());
    let installs: Installations = api(endpoint_url, Some(&token)).await?;
    let Some(installation) = installs.installations.first() else {
        tx.commit().await?;
        return Ok(Json(json!({"repositories":[], "next_cursor":null})));
    };
    let mut url = endpoint(&[
        "user",
        "installations",
        &installation.id.to_string(),
        "repositories",
    ]);
    url.query_pairs_mut()
        .append_pair("per_page", &PAGE.to_string())
        .append_pair("page", &repo_page.to_string());
    let repositories: Repositories = api(url, Some(&token)).await?;
    let next = if repositories.repositories.len() == PAGE && repo_page < 100 {
        Some(format!("{installation_page}:{}", repo_page + 1))
    } else if installation_page < 100 {
        Some(format!("{}:1", installation_page + 1))
    } else {
        None
    };
    let mut list = Vec::new();
    for repo in repositories.repositories {
        let id: Uuid = sqlx::query_scalar("INSERT INTO zenv.github_selections (candidate_id, connection_id, repo_id, installation_id)
            VALUES ($1, $2, $3, $4) ON CONFLICT (connection_id, repo_id) DO UPDATE SET installation_id = excluded.installation_id RETURNING id")
            .bind(owner.id).bind(connection).bind(repo.id).bind(installation.id).fetch_one(&mut *tx).await?;
        list.push(json!({"id":id, "name":repo.full_name, "description":repo.description, "visibility":if repo.private {"private"} else {"public"}}));
    }
    tx.commit().await?;
    Ok(Json(json!({"repositories":list,"next_cursor":next})))
}

pub(crate) struct RepoText {
    pub url: Option<String>,
    pub locator: String,
    pub sha: String,
    pub text: String,
    pub connection: Option<Uuid>,
    pub repo: i64,
    pub file_kind: &'static str,
}
async fn readme(
    repo: Repository,
    token: Option<&str>,
    connection: Option<Uuid>,
) -> Result<RepoText> {
    let (owner, name) = repo
        .full_name
        .split_once('/')
        .filter(|(owner, name)| segment(owner) && segment(name))
        .ok_or_else(github_error)?;
    let commit: Commit = api(
        endpoint(&["repos", owner, name, "commits", &repo.default_branch]),
        token,
    )
    .await?;
    if commit.sha.len() != 40 || !commit.sha.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(github_error());
    }
    let mut url = endpoint(&["repos", owner, name, "readme"]);
    url.query_pairs_mut().append_pair("ref", &commit.sha);
    let readme: Readme = api(url, token).await?;
    if repo.private {
        verify_blob(owner, name, &commit.sha, &readme.path, token).await?;
    }
    decode_blob(&repo, readme, commit.sha, connection, "readme")
}

#[derive(Deserialize)]
struct Tree {
    tree: Vec<TreeEntry>,
    truncated: bool,
}
#[derive(Deserialize)]
struct TreeEntry {
    path: String,
    mode: String,
}
async fn verify_blob(
    owner: &str,
    name: &str,
    sha: &str,
    path: &str,
    token: Option<&str>,
) -> Result<()> {
    let mut url = endpoint(&["repos", owner, name, "git", "trees", sha]);
    url.query_pairs_mut().append_pair("recursive", "1");
    let tree: Tree = api(url, token).await?;
    if tree.truncated
        || !tree
            .tree
            .iter()
            .any(|entry| entry.path == path && matches!(entry.mode.as_str(), "100644" | "100755"))
    {
        return Err(ApiError::invalid(
            "repository_files",
            "Select a regular file at the pinned commit.",
        ));
    }
    Ok(())
}

pub(crate) fn allowed_file(path: &str) -> bool {
    path.len() <= 200
        && path
            .split('/')
            .all(|part| segment(part) && !part.starts_with('.'))
        && path.rsplit('/').next().is_some_and(|name| {
            let name = name.to_ascii_lowercase();
            name.ends_with(".md")
                || name.ends_with(".rst")
                || matches!(
                    name.as_str(),
                    "cargo.toml" | "package.json" | "pyproject.toml" | "go.mod"
                )
        })
}

fn decode_blob(
    repo: &Repository,
    blob: Readme,
    sha: String,
    connection: Option<Uuid>,
    file_kind: &'static str,
) -> Result<RepoText> {
    if blob.kind != "file" || blob.encoding.as_deref() != Some("base64") {
        return Err(github_error());
    }
    let content = blob
        .content
        .ok_or_else(github_error)?
        .replace(['\r', '\n'], "");
    let bytes = STANDARD.decode(content).map_err(|_| github_error())?;
    if bytes.len() > 96 * 1024 || bytes.contains(&0) {
        return Err(github_error());
    }
    Ok(RepoText {
        url: (!repo.private).then(|| format!("https://github.com/{}", repo.full_name)),
        locator: format!("{} at {}", blob.path, sha),
        sha,
        text: String::from_utf8(bytes).map_err(|_| github_error())?,
        connection,
        repo: repo.id,
        file_kind,
    })
}

pub(crate) fn public_repo(url: &str) -> Result<(String, String)> {
    let url = crate::sources::public_url(url)?;
    let pieces: Vec<_> = url.path().trim_matches('/').split('/').collect();
    if url.host_str() != Some("github.com")
        || pieces.len() != 2
        || pieces.iter().any(|piece| !segment(piece))
    {
        return Err(ApiError::invalid(
            "repository_urls",
            "Use a public github.com/owner/repository URL.",
        ));
    }
    Ok((pieces[0].to_owned(), pieces[1].to_owned()))
}
pub(crate) async fn read_public(owner: &str, name: &str) -> Result<RepoText> {
    let repo: Repository = api(endpoint(&["repos", owner, name]), None).await?;
    if repo.private {
        return Err(ApiError::not_found());
    }
    readme(repo, None, None).await
}
pub(crate) async fn read_selected(
    db: &mut PgConnection,
    owner: Uuid,
    selected: Uuid,
    paths: &[String],
) -> Result<Vec<RepoText>> {
    let (connection, token) = access(db, owner).await?;
    let repo_id: i64 = sqlx::query_scalar("SELECT repo_id FROM zenv.github_selections WHERE id = $1 AND candidate_id = $2 AND connection_id = $3")
        .bind(selected).bind(owner).bind(connection).fetch_optional(db).await?.ok_or_else(ApiError::not_found)?;
    let repo: Repository = api(
        endpoint(&["repositories", &repo_id.to_string()]),
        Some(&token),
    )
    .await?;
    let readme = readme(repo, Some(&token), Some(connection)).await?;
    let mut results = Vec::new();
    if !paths.is_empty() {
        let repo: Repository = api(
            endpoint(&["repositories", &repo_id.to_string()]),
            Some(&token),
        )
        .await?;
        let (account, name) = repo
            .full_name
            .split_once('/')
            .filter(|(account, name)| segment(account) && segment(name))
            .ok_or_else(github_error)?;
        for path in paths {
            verify_blob(account, name, &readme.sha, path, Some(&token)).await?;
            let mut segments = vec!["repos", account, name, "contents"];
            segments.extend(path.split('/'));
            let mut url = endpoint(&segments);
            url.query_pairs_mut().append_pair("ref", &readme.sha);
            let blob: Readme = api(url, Some(&token)).await?;
            if blob.path != *path {
                return Err(github_error());
            }
            results.push(decode_blob(
                &repo,
                blob,
                readme.sha.clone(),
                Some(connection),
                "file",
            )?);
        }
    }
    results.insert(0, readme);
    Ok(results)
}

pub(crate) async fn disconnect(
    State(state): State<AppState>,
    Extension(identity): Extension<Identity>,
) -> Result<StatusCode> {
    let mut tx = state.db.begin().await?;
    let owner = db::candidate(&mut tx, identity, true).await?;
    owner.active()?;
    let existing: Option<Uuid> =
        sqlx::query_scalar("SELECT id FROM zenv.github_connections WHERE candidate_id = $1")
            .bind(owner.id)
            .fetch_optional(&mut *tx)
            .await?;
    sqlx::query("DELETE FROM zenv.github_oauth_states WHERE candidate_id = $1")
        .bind(owner.id)
        .execute(&mut *tx)
        .await?;
    if let Some(connection) = existing {
        invalidate(&mut tx, connection).await?;
        sqlx::query("DELETE FROM zenv.github_connections WHERE id = $1")
            .bind(connection)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn checked_packet(
    db: &mut PgConnection,
    owner: Uuid,
    extraction: Uuid,
) -> Result<bool> {
    let repositories: Vec<(Uuid,i64)> = sqlx::query_as(
        "SELECT DISTINCT s.connection_id,s.github_repo_id FROM zenv.extraction_sources s JOIN zenv.extraction_passages p ON p.source_id=s.id
         WHERE s.candidate_id=$1 AND s.extraction_id=$2 AND s.connection_id IS NOT NULL AND p.approval='approved'"
    ).bind(owner).bind(extraction).fetch_all(&mut *db).await?;
    if repositories.is_empty() {
        return Ok(true);
    }
    let Ok((connection, token)) = access(db, owner).await else {
        return Ok(false);
    };
    for (selected_connection, repo) in repositories {
        if selected_connection != connection
            || api::<Repository>(endpoint(&["repositories", &repo.to_string()]), Some(&token))
                .await
                .is_err()
        {
            return Ok(false);
        }
    }
    Ok(true)
}

pub(crate) async fn exclude_deselected(
    db: &mut PgConnection,
    owner: Uuid,
    selected: &[i64],
) -> Result<()> {
    sqlx::query("UPDATE zenv.match_runs r SET invalidated_at=now() WHERE r.candidate_id=$1 AND r.invalidated_at IS NULL
        AND EXISTS (SELECT FROM zenv.match_items m JOIN zenv.evidence e ON e.id=m.work_evidence_id
        WHERE m.match_run_id=r.id AND e.github_connection_id IS NOT NULL AND NOT (e.github_repo_id=ANY($2)))")
        .bind(owner).bind(selected).execute(&mut *db).await?;
    sqlx::query("UPDATE zenv.evidence SET verification_state='withdrawn' WHERE owner_id=$1 AND scope='private'
        AND github_connection_id IS NOT NULL AND NOT (github_repo_id=ANY($2))")
        .bind(owner).bind(selected).execute(db).await?;
    Ok(())
}

async fn invalidate(db: &mut PgConnection, connection: Uuid) -> Result<()> {
    sqlx::query("UPDATE zenv.match_runs r SET invalidated_at = now() WHERE r.invalidated_at IS NULL AND EXISTS (
        SELECT FROM zenv.match_items m JOIN zenv.evidence e ON e.id = m.work_evidence_id WHERE m.match_run_id = r.id AND e.github_connection_id = $1)")
        .bind(connection).execute(&mut *db).await?;
    sqlx::query("UPDATE zenv.evidence SET verification_state = 'withdrawn' WHERE github_connection_id = $1 AND scope = 'private'")
        .bind(connection).execute(&mut *db).await?;
    sqlx::query("DELETE FROM zenv.extraction_sources WHERE connection_id = $1")
        .bind(connection)
        .execute(&mut *db)
        .await?;
    Ok(())
}

fn delivery_header<'a>(headers: &'a HeaderMap, name: &'static str) -> Result<&'a str> {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .ok_or_else(|| ApiError::invalid(name, "A valid GitHub delivery header is required."))
}

pub(crate) async fn webhook(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<StatusCode> {
    let secret = required("GITHUB_WEBHOOK_SECRET")?;
    let signature = delivery_header(&headers, "x-hub-signature-256")?;
    let mut mac =
        <Hmac<Sha256> as Mac>::new_from_slice(secret.as_bytes()).map_err(|_| github_error())?;
    mac.update(&body);
    let expected = format!("sha256={:x}", mac.finalize().into_bytes());
    if !bool::from(expected.as_bytes().ct_eq(signature.as_bytes())) {
        return Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            "invalid_signature",
            "Invalid GitHub delivery signature.",
        ));
    }
    let delivery = db::id(delivery_header(&headers, "x-github-delivery")?)?;
    let event = delivery_header(&headers, "x-github-event")?;
    if event.len() > 80 {
        return Err(ApiError::invalid("event", "Invalid GitHub event."));
    }
    let payload: Value = serde_json::from_slice(&body)
        .map_err(|_| ApiError::invalid("body", "Invalid GitHub event."))?;
    let mut tx = state.db.begin().await?;
    let inserted = sqlx::query(
        "INSERT INTO zenv.github_deliveries (id,event) VALUES ($1,$2) ON CONFLICT DO NOTHING",
    )
    .bind(delivery)
    .bind(event)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    let action = payload["action"].as_str().unwrap_or("");
    if inserted == 1 {
        let affected: Vec<(Uuid, Uuid)> = match (event,action) {
            ("installation", "deleted" | "suspend") | ("installation_repositories", "removed") => {
                sqlx::query_as("SELECT DISTINCT connection_id,candidate_id FROM zenv.github_selections WHERE installation_id=$1 ORDER BY candidate_id")
                    .bind(payload["installation"]["id"].as_i64()).fetch_all(&mut *tx).await?
            }
            ("github_app_authorization","revoked") => {
                sqlx::query_as("SELECT id,candidate_id FROM zenv.github_connections WHERE github_user_id=$1 ORDER BY candidate_id")
                    .bind(payload["sender"]["id"].as_i64()).fetch_all(&mut *tx).await?
            }
            _ => Vec::new(),
        };
        for (connection, owner) in affected {
            sqlx::query("SELECT id FROM zenv.candidates WHERE id=$1 FOR UPDATE")
                .bind(owner)
                .execute(&mut *tx)
                .await?;
            invalidate(&mut tx, connection).await?;
            sqlx::query("DELETE FROM zenv.github_connections WHERE id=$1")
                .bind(connection)
                .execute(&mut *tx)
                .await?;
        }
    }
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}
