use std::{collections::HashSet, env, time::Duration};

use anyhow::{Context, ensure};
use axum::{
    extract::{Request, State},
    http::{StatusCode, header},
    middleware::Next,
    response::Response,
};
use reqwest::{Client, Url};
use serde::Deserialize;
use uuid::Uuid;

use crate::{
    AppState,
    error::{ApiError, Result},
};

#[derive(Clone)]
pub(crate) struct Auth {
    client: Client,
    user_url: Url,
    publishable_key: String,
    allowlist: HashSet<String>,
}

#[derive(Clone, Copy)]
pub(crate) struct Identity(pub Uuid);

#[derive(Deserialize)]
struct SupabaseUser {
    id: Uuid,
    email: Option<String>,
    email_confirmed_at: Option<String>,
}

impl Auth {
    pub(crate) fn from_env() -> anyhow::Result<Self> {
        let url = env::var("SUPABASE_URL").context("set SUPABASE_URL")?;
        let project_url = Url::parse(&url).context("invalid SUPABASE_URL")?;
        ensure!(
            project_url.scheme() == "https"
                && project_url.username().is_empty()
                && project_url.password().is_none(),
            "SUPABASE_URL must be an HTTPS project URL"
        );
        let publishable_key =
            env::var("SUPABASE_PUBLISHABLE_KEY").context("set SUPABASE_PUBLISHABLE_KEY")?;
        ensure!(
            publishable_key.starts_with("sb_publishable_"),
            "use the Supabase publishable key"
        );
        let allowlist: HashSet<_> = env::var("PILOT_ALLOWED_EMAILS")
            .context("set PILOT_ALLOWED_EMAILS")?
            .split(',')
            .map(|value| value.trim().to_lowercase())
            .filter(|value| !value.is_empty())
            .collect();
        ensure!(
            !allowlist.is_empty(),
            "PILOT_ALLOWED_EMAILS must contain at least one email"
        );
        Ok(Self {
            client: Client::builder()
                .timeout(Duration::from_secs(5))
                .redirect(reqwest::redirect::Policy::none())
                .build()?,
            user_url: project_url.join("/auth/v1/user")?,
            publishable_key,
            allowlist,
        })
    }

    async fn verify(&self, token: &str) -> Result<Identity> {
        let response = self
            .client
            .get(self.user_url.clone())
            .header("apikey", &self.publishable_key)
            .bearer_auth(token)
            .send()
            .await
            .map_err(|_| ApiError::unavailable())?;
        match response.status() {
            StatusCode::OK => {}
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => return Err(unauthorized()),
            _ => return Err(ApiError::unavailable()),
        }
        let user: SupabaseUser = response.json().await.map_err(|_| ApiError::unavailable())?;
        let allowed = user
            .email
            .is_some_and(|email| self.allowlist.contains(&email.to_lowercase()));
        if !allowed || user.email_confirmed_at.is_none() {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "pilot_access_required",
                "A confirmed email on the pilot allowlist is required.",
            ));
        }
        Ok(Identity(user.id))
    }
}

fn unauthorized() -> ApiError {
    ApiError::new(
        StatusCode::UNAUTHORIZED,
        "authentication_required",
        "Sign in to continue.",
    )
}

pub(crate) async fn authenticate(
    State(state): State<AppState>,
    mut request: Request,
    next: Next,
) -> Result<Response> {
    let authorization = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .ok_or_else(unauthorized)?;
    let (scheme, token) = authorization.split_once(' ').ok_or_else(unauthorized)?;
    if !scheme.eq_ignore_ascii_case("Bearer")
        || token.is_empty()
        || token.contains(char::is_whitespace)
    {
        return Err(unauthorized());
    }
    let identity = state.auth.verify(token).await?;
    request.extensions_mut().insert(identity);
    let mut response = next.run(request).await;
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("private, no-store"),
    );
    Ok(response)
}

#[cfg(test)]
mod tests;
