use std::{env, time::Duration};

use super::{
    AppState, Auth, Client, Method, PgPool, Router, StatusCode, Uuid, Value, get, json, router,
    serve,
};
use axum::Json;
use reqwest::{Url, header};

async fn github_preflight(client: &Client, base: &str, token: &str) {
    let connect = format!("{base}/v1/github/connect");
    let anonymous = client
        .post(&connect)
        .send()
        .await
        .expect("call GitHub connect");
    assert_eq!(anonymous.status(), StatusCode::UNAUTHORIZED);

    let response = client
        .post(connect)
        .bearer_auth(token)
        .send()
        .await
        .expect("start GitHub authorization");
    assert_eq!(response.status(), StatusCode::OK);
    let cookie = response
        .headers()
        .get(header::SET_COOKIE)
        .expect("GitHub state cookie")
        .to_str()
        .expect("valid cookie header")
        .to_owned();
    let body: Value = response
        .json()
        .await
        .expect("decode GitHub authorization response");
    let url = Url::parse(
        body["authorization_url"]
            .as_str()
            .expect("GitHub authorization URL"),
    )
    .expect("valid GitHub authorization URL");
    assert_eq!(url.scheme(), "https");
    assert_eq!(url.host_str(), Some("github.com"));
    assert_eq!(url.path(), "/login/oauth/authorize");
    let parameters: std::collections::HashMap<_, _> = url.query_pairs().collect();
    let redirect = env::var("GITHUB_REDIRECT_URI").expect("configure the GitHub callback");
    assert!(
        parameters["redirect_uri"] == redirect,
        "GitHub callback matches the environment"
    );
    let client_id = env::var("GITHUB_CLIENT_ID").expect("configure the GitHub client ID");
    assert!(
        parameters["client_id"] == client_id,
        "authorization uses the configured app"
    );
    let state = &parameters["state"];
    assert_eq!(state.len(), 64);
    let mut attributes = cookie.split("; ");
    assert!(
        attributes.next() == Some(&format!("__Host-zenv-github={state}")),
        "cookie carries the authorization state"
    );
    let attributes: Vec<_> = attributes.collect();
    for required in ["Path=/", "Secure", "HttpOnly", "SameSite=Lax"] {
        assert!(
            attributes.contains(&required),
            "missing state cookie attribute {required}"
        );
    }

    let callback = client
        .get(format!("{base}/v1/github/callback"))
        .send()
        .await
        .expect("call the callback without authorization");
    assert_eq!(callback.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let repos = client
        .get(format!("{base}/v1/github/repos"))
        .bearer_auth(token)
        .send()
        .await
        .expect("request repositories before authorizing");
    assert_eq!(repos.status(), StatusCode::NOT_FOUND);

    let github = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(15))
        .build()
        .unwrap();
    let response = github
        .get(url.clone())
        .send()
        .await
        .unwrap_or_else(|error| {
            panic!(
                "GitHub authorization request failed: {}",
                error.without_url()
            )
        });
    let sign_in_redirect = response
        .headers()
        .get(header::LOCATION)
        .and_then(|location| location.to_str().ok())
        .and_then(|location| url.join(location).ok())
        .is_some_and(|location| {
            location.host_str() == Some("github.com") && location.path() == "/login"
        });
    assert!(
        response.status().is_success() || (response.status().is_redirection() && sign_in_redirect),
        "GitHub authorization endpoint returned HTTP {}",
        response.status()
    );
    eprintln!(
        "GitHub authorization start passed, HTTP {} from GitHub. Browser consent is required to finish the callback.",
        response.status()
    );
}

#[tokio::test]
#[ignore = "run through tests/run_pilot.py with a disposable seeded database"]
async fn live_pilot_case() {
    let case = env::var("PILOT_LIVE_CASE").expect("run through tests/run_pilot.py");
    let database_url =
        env::var("PILOT_TEST_DATABASE_URL").expect("use the disposable test database");
    let db = PgPool::connect(&database_url)
        .await
        .expect("connect to test database");
    let role: String = sqlx::query_scalar("SELECT current_user::text")
        .fetch_one(&db)
        .await
        .expect("read runtime role");
    assert_eq!(role, "zenv_api");

    if case == "catalog-covered" {
        let admin_url =
            env::var("PILOT_TEST_ADMIN_DATABASE_URL").expect("use the disposable test database");
        let admin = PgPool::connect(&admin_url)
            .await
            .expect("connect to catalog fixture database");
        sqlx::query(
            "WITH fixtures AS (
                INSERT INTO zenv.companies (canonical_name, registrable_domain, website_url, status, checked_at)
                SELECT 'Pilot fixture ' || n, 'queue-' || n || '.example.test',
                       'https://queue-' || n || '.example.test/', 'active', now()
                FROM generate_series(1, 5) AS n RETURNING id, website_url
            )
            INSERT INTO zenv.evidence (company_id, scope, subject, field, claim, excerpt, publisher,
                source_tier, final_url, permission_scope, verification_state, source_attributes)
            SELECT fixtures.id, 'public', 'company', 'product', seed.claim, seed.excerpt, 'Pilot fixture',
                   'official', fixtures.website_url, 'catalog', 'verified', seed.source_attributes
            FROM fixtures CROSS JOIN zenv.evidence seed
            WHERE seed.id = '12000000-0000-4000-8000-000000000001'",
        ).execute(&admin).await.expect("insert catalog coverage fixtures");
    }

    let (auth, token) = if let Ok(token) = env::var("PILOT_TEST_ACCESS_TOKEN") {
        (Auth::from_env().expect("configure Supabase Auth"), token)
    } else {
        let id = Uuid::new_v4();
        let verifier = serve(Router::new().route("/auth/v1/user", get(move || async move {
            Json(json!({"id": id, "email": "pilot@example.test", "email_confirmed_at": "2026-12-13T00:00:00Z"}))
        }))).await;
        (
            Auth {
                client: Client::new(),
                user_url: format!("{verifier}/auth/v1/user").parse().unwrap(),
                publishable_key: "sb_publishable_fixture".into(),
                allowlist: ["pilot@example.test".into()].into(),
            },
            "fixture-user".into(),
        )
    };
    let base = serve(router(AppState {
        db: db.clone(),
        auth,
    }))
    .await;
    let client = Client::builder()
        .timeout(Duration::from_secs(60))
        .build()
        .unwrap();
    if case == "github" {
        github_preflight(&client, &base, &token).await;
        return;
    }
    let send = |method: Method, path: String, status: StatusCode, body: Option<Value>| {
        let mut request = client
            .request(method.clone(), format!("{base}{path}"))
            .bearer_auth(&token);
        if let Some(body) = body {
            request = request
                .json(&body)
                .header("Idempotency-Key", Uuid::new_v4().to_string());
        }
        async move {
            let response = request.send().await.expect("call local Rust API");
            assert_eq!(response.status(), status, "{method} {path}");
            response.json::<Value>().await.expect("decode API JSON")
        }
    };

    let response = client
        .get(format!("{base}/v1/profile"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let profile = send(Method::GET, "/v1/profile".into(), StatusCode::OK, None).await;
    let version = if profile["confirmed_version"].is_null() {
        send(Method::POST, "/v1/profile/versions".into(), StatusCode::CREATED, Some(json!({
            "expected_revision": profile["profile_revision"],
            "claims": [{"claim_type": "project", "statement": "I built a background job queue with retries.",
                "tags": ["background jobs", "retries"], "ownership": "I implemented the queue and retry logic."}]
        }))).await["confirmed_version"]["id"].clone()
    } else {
        profile["confirmed_version"]["id"].clone()
    };
    assert!(version.is_string());

    let search = !matches!(case.as_str(), "seeded" | "opt-out" | "catalog-covered");
    let run = send(
        Method::POST,
        "/v1/match-runs".into(),
        StatusCode::ACCEPTED,
        Some(json!({
            "profile_version_id": version,
            "additional_discovery": search || case == "opt-out",
            "current_run_preferences": {
                "exploratory_outreach": {"value": case != "opt-out", "required": false},
                "target_functions": {"value": ["backend"], "required": true}
            }
        })),
    )
    .await;
    let job_id = run["job_id"].as_str().unwrap();
    let run_id = run["match_run_id"].as_str().unwrap();
    let job = send(
        Method::GET,
        format!("/v1/jobs/{job_id}"),
        StatusCode::OK,
        None,
    )
    .await;
    let matches = send(
        Method::GET,
        format!("/v1/match-runs/{run_id}"),
        StatusCode::OK,
        None,
    )
    .await;
    let outcome = matches["discovery_outcome"]
        .as_str()
        .expect("read discovery outcome");
    let usage: Vec<(String, i32, Option<i32>)> = sqlx::query_as(
        "SELECT provider, reserved_units, actual_units FROM zenv.provider_usage WHERE job_id = $1",
    )
    .bind(Uuid::parse_str(job_id).unwrap())
    .fetch_all(&db)
    .await
    .expect("read provider usage");
    eprintln!("{case}: discovery outcome {outcome}, provider usage {usage:?}");

    let cards = matches["cold_outreach"].as_array().unwrap();
    let companies: std::collections::HashSet<_> = cards
        .iter()
        .map(|card| card["company"]["id"].as_str().unwrap())
        .collect();
    assert_eq!(companies.len(), cards.len());
    assert!(cards.len() <= 5);
    match case.as_str() {
        "seeded" | "budget-exhausted" => {
            assert!(usage.is_empty());
            let (expected_outcome, expected_state) = if case == "seeded" {
                ("catalog_only", "succeeded")
            } else {
                ("provider_budget_unavailable", "succeeded_with_fallback")
            };
            assert_eq!(outcome, expected_outcome);
            assert_eq!(job["state"], expected_state);
            assert!(!cards.is_empty(), "catalog matches should remain available");
        }
        "opt-out" => {
            assert!(usage.is_empty());
            assert!(cards.is_empty());
            assert_eq!(outcome, "exploratory_outreach_disabled");
        }
        "catalog-covered" => {
            assert!(usage.is_empty());
            assert_eq!(cards.len(), 5);
            assert_eq!(outcome, "catalog_only");
        }
        "langsearch" | "tavily" => {
            assert_eq!(usage, [(case.clone(), 1, Some(1))]);
            assert!(
                matches!(
                    outcome,
                    "live_discovery_verified"
                        | "no_new_qualified_companies"
                        | "no_new_verified_companies"
                ),
                "{case} did not return a usable search response ({outcome})"
            );
            assert_eq!(job["state"], "succeeded");
        }
        _ => panic!("unknown pilot case"),
    }

    if case == "seeded" {
        let card = cards
            .iter()
            .find(|card| card["company"]["name"] == "Trigger.dev")
            .expect("seeded Trigger.dev match");
        let contact = send(
            Method::POST,
            format!("/v1/matches/{}/contacts", card["id"].as_str().unwrap()),
            StatusCode::OK,
            Some(json!({})),
        )
        .await;
        assert_eq!(contact["status"], "public_route_found");
        let draft = send(
            Method::POST,
            "/v1/outreach".into(),
            StatusCode::CREATED,
            Some(json!({
                "match_id": card["id"], "evidence_ids": card["evidence_ids"],
                "recipient": {"type": "work_email", "address": "team@example.test"}
            })),
        )
        .await;
        assert!(
            draft["draft"]["body"]
                .as_str()
                .unwrap()
                .contains("I built a background job queue with retries.")
        );
        let edited = send(Method::PATCH, format!("/v1/outreach/{}/draft", draft["id"].as_str().unwrap()),
            StatusCode::OK, Some(json!({"expected_revision": draft["revision"], "subject": "Fixture draft", "body": "Edited draft"}))).await;
        assert_eq!(edited["revision"], 2);
    }
}
