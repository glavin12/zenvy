mod auth;
mod db;
mod discovery;
mod error;
mod extraction;
mod github;
mod jobs;
mod matching;
mod outreach;
mod profile;
mod roles;
mod sources;

use std::{env, time::Duration};

use anyhow::Context;
use axum::{
    Json, Router,
    extract::DefaultBodyLimit,
    middleware,
    routing::{get, patch, post, put},
};
use serde_json::json;
use sqlx::{Connection, PgConnection, PgPool, postgres::PgPoolOptions};

use crate::error::ApiError;

#[derive(Clone)]
struct AppState {
    db: PgPool,
    auth: auth::Auth,
}

fn router(state: AppState) -> Router {
    let private = Router::new()
        .route("/profile", get(profile::get_profile))
        .route("/github/connect", post(github::connect))
        .route("/github/repos", get(github::repos))
        .route(
            "/github/connection",
            axum::routing::delete(github::disconnect),
        )
        .route(
            "/profile/extractions",
            post(extraction::start).layer(DefaultBodyLimit::max(3 * 1024 * 1024 + 65_536)),
        )
        .route(
            "/profile/extractions/{id}/approval",
            post(extraction::approve),
        )
        .route("/profile/versions", post(profile::confirm_profile))
        .route("/profile/deletion", post(profile::delete_profile))
        .route("/preferences", get(profile::get_preferences))
        .route(
            "/preferences/{key}",
            put(profile::save_preference).delete(profile::forget_preference),
        )
        .route("/match-runs", post(matching::create_run))
        .route("/match-runs/{id}", get(matching::get_run))
        .route("/matches/{id}/contacts", post(matching::find_contact))
        .route("/evidence/{id}", get(matching::get_evidence))
        .route("/jobs/{id}", get(db::get_job))
        .route("/outreach", get(outreach::list).post(outreach::create))
        .route("/outreach/{id}/draft", patch(outreach::edit))
        .route("/outreach/{id}/events", post(outreach::record_event))
        .fallback(|| async { ApiError::not_found() })
        .method_not_allowed_fallback(method_not_allowed)
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            auth::authenticate,
        ));

    Router::new()
        .nest("/v1", private)
        .route("/v1/github/callback", get(github::callback))
        .route(
            "/webhooks/github",
            post(github::webhook).layer(DefaultBodyLimit::max(1024 * 1024)),
        )
        .route("/internal/schedules/catalog/queue", post(jobs::schedule))
        .route("/internal/jobs/claim", post(jobs::claim))
        .route("/internal/jobs/{id}/heartbeat", post(jobs::heartbeat))
        .route("/internal/jobs/{id}/steps/{step}", post(jobs::step))
        .route("/internal/jobs/{id}/finish", post(jobs::finish))
        .route("/healthz", get(|| async { Json(json!({"status": "ok"})) }))
        .route(
            "/readyz",
            get(
                |axum::extract::State(state): axum::extract::State<AppState>| async move {
                    sqlx::query("SELECT 1 FROM zenv.companies, zenv.roles, zenv.profile_extractions LIMIT 0")
                        .execute(&state.db)
                        .await
                        .map_err(ApiError::from)?;
                    Ok::<_, ApiError>(Json(json!({"status": "ready"})))
                },
            ),
        )
        .fallback(|| async { ApiError::not_found() })
        .method_not_allowed_fallback(method_not_allowed)
        .layer(DefaultBodyLimit::max(64 * 1024))
        .with_state(state)
}

async fn method_not_allowed() -> ApiError {
    ApiError::new(
        axum::http::StatusCode::METHOD_NOT_ALLOWED,
        "method_not_allowed",
        "Use a supported method for this resource.",
    )
}

async fn migrate() -> anyhow::Result<()> {
    let url = env::var("MIGRATION_DATABASE_URL").context("set MIGRATION_DATABASE_URL")?;
    let mut connection = PgConnection::connect(&url)
        .await
        .context("connect for migrations")?;
    sqlx::query("CREATE SCHEMA IF NOT EXISTS zenv_migrations")
        .execute(&mut connection)
        .await?;
    sqlx::query("REVOKE ALL ON SCHEMA zenv_migrations FROM PUBLIC")
        .execute(&mut connection)
        .await?;
    sqlx::query("SET search_path TO zenv_migrations, pg_catalog")
        .execute(&mut connection)
        .await?;
    sqlx::migrate!("../../db/migrations")
        .run(&mut connection)
        .await?;
    println!("Database migrations applied");
    Ok(())
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    dotenvy::dotenv().ok();
    if env::args().nth(1).as_deref() == Some("migrate") {
        return migrate().await;
    }

    if let (Ok(worker), Ok(scheduler)) = (
        env::var("WORKER_API_TOKEN"),
        env::var("SCHEDULER_API_TOKEN"),
    ) {
        anyhow::ensure!(
            worker != scheduler,
            "Worker and scheduler credentials must differ"
        );
    }
    let auth = auth::Auth::from_env()?;
    let database_url = env::var("DATABASE_URL").context("set DATABASE_URL")?;
    let db = PgPoolOptions::new()
        .max_connections(5)
        .acquire_timeout(Duration::from_secs(5))
        .after_connect(|connection, _| {
            Box::pin(async move {
                sqlx::query("SET TIME ZONE 'UTC'")
                    .execute(connection)
                    .await?;
                Ok(())
            })
        })
        .connect(&database_url)
        .await
        .context("connect as the API database role")?;
    let cleanup_pool = db.clone();
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(900));
        loop {
            interval.tick().await;
            if sqlx::query(
                "WITH expired AS (
                DELETE FROM zenv.profile_extractions WHERE expires_at <= now() RETURNING job_id
              ) UPDATE zenv.jobs SET state='failed',reason='source_expired',finished_at=now()
                WHERE id IN (SELECT job_id FROM expired) AND state IN ('queued','running')",
            )
            .execute(&cleanup_pool)
            .await
            .is_err()
            {
                eprintln!("Expired profile packet cleanup failed");
            }
        }
    });
    let bind_addr = env::var("BIND_ADDR").unwrap_or_else(|_| "127.0.0.1:3001".to_owned());
    let listener = tokio::net::TcpListener::bind(&bind_addr)
        .await
        .context("bind API listener")?;
    println!("Zenv API listening on {}", listener.local_addr()?);
    axum::serve(listener, router(AppState { db, auth }))
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await
        .context("run API")
}
