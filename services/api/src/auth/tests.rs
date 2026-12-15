use std::collections::HashSet;

use axum::{Json, Router, http::HeaderMap, routing::get};
use reqwest::{Client, Method, StatusCode};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

use crate::{AppState, router};

use super::Auth;

mod live;

async fn serve(router: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    format!("http://{addr}")
}

#[tokio::test]
#[ignore = "uses a disposable migrated, seeded Postgres database and local listeners"]
async fn pilot_flow() {
    let db = PgPool::connect(&std::env::var("PILOT_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    let first_user = Uuid::new_v4();
    let second_user = Uuid::new_v4();
    let verifier = serve(Router::new().route(
        "/auth/v1/user",
        get(move |headers: HeaderMap| async move {
            assert_eq!(headers["apikey"], "sb_publishable_fixture");
            let (id, email, confirmed) =
                match headers.get("authorization").and_then(|h| h.to_str().ok()) {
                    Some("Bearer first") => (first_user, "first@example.test", true),
                    Some("Bearer second") => (second_user, "second@example.test", true),
                    Some("Bearer outsider") => (Uuid::nil(), "outside@example.test", true),
                    Some("Bearer unconfirmed") => (first_user, "first@example.test", false),
                    _ => return (StatusCode::UNAUTHORIZED, Json(json!(null))),
                };
            (
                StatusCode::OK,
                Json(json!({
                    "id": id, "email": email,
                    "email_confirmed_at": confirmed.then_some("2026-01-01T00:00:00Z"),
                    "identities": [{"provider":"email"}]
                })),
            )
        }),
    ))
    .await;
    let auth = Auth {
        client: Client::new(),
        user_url: format!("{verifier}/auth/v1/user").parse().unwrap(),
        publishable_key: "sb_publishable_fixture".to_owned(),
        allowlist: HashSet::from([
            "first@example.test".to_owned(),
            "second@example.test".to_owned(),
        ]),
    };
    let base = serve(router(AppState {
        db: db.clone(),
        auth,
    }))
    .await;
    let client = Client::new();
    let send = |method: Method,
                path: String,
                token: &'static str,
                key: &'static str,
                body: Option<Value>| {
        let mut request = client
            .request(method, format!("{base}{path}"))
            .bearer_auth(token);
        if !key.is_empty() {
            request = request.header("Idempotency-Key", key);
        }
        if let Some(body) = body {
            request = request.json(&body);
        }
        async move {
            let response = request.send().await.unwrap();
            (response.status(), response.json::<Value>().await.unwrap())
        }
    };

    let (status, _) = send(Method::GET, "/readyz".into(), "invalid", "", None).await;
    assert_eq!(status, 200);
    let (status, _) = send(Method::GET, "/v1/profile".into(), "invalid", "", None).await;
    assert_eq!(status, 401);
    let (status, _) = send(Method::GET, "/v1/profile".into(), "outsider", "", None).await;
    assert_eq!(status, 403);
    let (status, _) = send(Method::GET, "/v1/profile".into(), "unconfirmed", "", None).await;
    assert_eq!(status, 403);

    let prefs = json!({"expected_revision":0,"value":true});
    let (status, body) = send(
        Method::PUT,
        "/v1/preferences/exploratory_outreach".into(),
        "first",
        "",
        Some(prefs),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["preference_revision"], 1);

    let confirmation = json!({
        "expected_revision":0,
        "expected_preference_revision":1,
        "claims":[{
            "claim_type":"project","statement":"I built a background job queue with retries.",
            "tags":["background jobs","retries"],"ownership":"I implemented the queue and retry logic."
        }],
        "preferences":{"target_functions":{"value":["backend"],"required":true}}
    });
    let (status, profile) = send(
        Method::POST,
        "/v1/profile/versions".into(),
        "first",
        "confirm",
        Some(confirmation.clone()),
    )
    .await;
    assert_eq!(status, 201, "{profile}");
    let (status, retried) = send(
        Method::POST,
        "/v1/profile/versions".into(),
        "first",
        "confirm",
        Some(confirmation.clone()),
    )
    .await;
    assert_eq!(status, 201, "{retried}");
    assert_eq!(retried, profile);
    let (status, error) = send(
        Method::POST,
        "/v1/profile/versions".into(),
        "first",
        "different",
        Some(confirmation),
    )
    .await;
    assert_eq!(status, 409, "{error}");
    assert_eq!(error["error"]["details"]["current_revision"], 1);

    let version = &profile["confirmed_version"]["id"];
    let (status, submitted) = send(
        Method::POST,
        "/v1/match-runs".into(),
        "first",
        "matches",
        Some(json!({"profile_version_id": version})),
    )
    .await;
    assert_eq!(status, 202, "{submitted}");
    let (status, error) = send(
        Method::POST,
        "/v1/match-runs".into(),
        "first",
        "matches",
        Some(json!({"profile_version_id": version, "additional_discovery":true})),
    )
    .await;
    assert_eq!(status, 409, "{error}");
    assert_eq!(error["error"]["code"], "idempotency_conflict");
    let job = submitted["job_id"].as_str().unwrap();
    let run = submitted["match_run_id"].as_str().unwrap();
    let (status, job_result) =
        send(Method::GET, format!("/v1/jobs/{job}"), "first", "", None).await;
    assert_eq!(status, 200, "{job_result}");
    assert_eq!(job_result["state"], "succeeded");
    let (status, _) = send(Method::GET, format!("/v1/jobs/{job}"), "second", "", None).await;
    assert_eq!(status, 404);
    let (status, result) = send(
        Method::GET,
        format!("/v1/match-runs/{run}"),
        "first",
        "",
        None,
    )
    .await;
    assert_eq!(status, 200, "{result}");
    let cards = result["cold_outreach"].as_array().unwrap();
    assert_eq!(cards.len(), 2);
    assert!(cards.iter().all(|card| card["company"]["name"] != "Svix"));
    assert!(
        cards
            .iter()
            .all(|card| card["feature_values"]["project_overlap"] == 20)
    );
    let companies: HashSet<_> = cards
        .iter()
        .map(|card| card["company"]["id"].as_str().unwrap())
        .collect();
    assert_eq!(companies.len(), cards.len());
    let card = &cards[0];
    let matched = card["id"].as_str().unwrap();
    let work = card["evidence_ids"][1].as_str().unwrap();
    let (status, _) = send(
        Method::GET,
        format!("/v1/evidence/{work}"),
        "second",
        "",
        None,
    )
    .await;
    assert_eq!(status, 404);
    let (status, _) = send(
        Method::GET,
        format!("/v1/match-runs/{run}"),
        "second",
        "",
        None,
    )
    .await;
    assert_eq!(status, 404);
    let trigger = cards
        .iter()
        .find(|card| card["company"]["name"] == "Trigger.dev")
        .unwrap();
    let trigger_id = trigger["id"].as_str().unwrap();
    let (status, found) = send(
        Method::POST,
        format!("/v1/matches/{trigger_id}/contacts"),
        "first",
        "public-contact",
        Some(json!({})),
    )
    .await;
    assert_eq!(status, 200, "{found}");
    assert_eq!(found["status"], "public_route_found");
    let contact_evidence = found["contact"]["evidence_id"].as_str().unwrap();
    let (status, _) = send(
        Method::GET,
        format!("/v1/evidence/{contact_evidence}"),
        "first",
        "",
        None,
    )
    .await;
    assert_eq!(status, 200);
    let inngest = cards
        .iter()
        .find(|card| card["company"]["name"] == "Inngest")
        .unwrap();
    let inngest_id = inngest["id"].as_str().unwrap();
    let (status, contact) = send(
        Method::POST,
        format!("/v1/matches/{inngest_id}/contacts"),
        "first",
        "contact",
        Some(json!({})),
    )
    .await;
    assert_eq!(status, 200, "{contact}");
    assert_eq!(contact["status"], "no_public_contact_found");

    let draft_input = json!({
        "match_id":matched, "recipient":{"type":"work_email","address":"team@example.test"},
        "evidence_ids":card["evidence_ids"]
    });
    let (status, draft) = send(
        Method::POST,
        "/v1/outreach".into(),
        "first",
        "draft",
        Some(draft_input.clone()),
    )
    .await;
    assert_eq!(status, 201, "{draft}");
    assert!(
        draft["draft"]["body"]
            .as_str()
            .unwrap()
            .contains("I built a background job queue with retries.")
    );
    let outreach = draft["id"].as_str().unwrap();
    let (status, edited) = send(
        Method::PATCH,
        format!("/v1/outreach/{outreach}/draft"),
        "first",
        "",
        Some(json!({"expected_revision":1,"subject":"Hello","body":"Edited draft"})),
    )
    .await;
    assert_eq!(status, 200, "{edited}");
    assert_eq!(edited["revision"], 2);
    let event = json!({"expected_revision":2,"kind":"sent"});
    let (first, second) = tokio::join!(
        send(
            Method::POST,
            format!("/v1/outreach/{outreach}/events"),
            "first",
            "sent",
            Some(event.clone())
        ),
        send(
            Method::POST,
            format!("/v1/outreach/{outreach}/events"),
            "first",
            "sent",
            Some(event)
        )
    );
    assert_eq!(first.0, 200, "{}", first.1);
    assert_eq!(first, second);
    assert!(first.1["due_at"].is_string());
    let (status, replied) = send(
        Method::POST,
        format!("/v1/outreach/{outreach}/events"),
        "first",
        "reply",
        Some(json!({"expected_revision":3,"kind":"replied"})),
    )
    .await;
    assert_eq!(status, 200, "{replied}");
    assert!(replied["due_at"].is_null());
    let (status, listed) = send(
        Method::GET,
        "/v1/outreach?status=replied&due=false&limit=1".into(),
        "first",
        "",
        None,
    )
    .await;
    assert_eq!(status, 200, "{listed}");
    assert_eq!(listed["items"][0]["id"], outreach);

    let (status, forgotten) = send(
        Method::DELETE,
        "/v1/preferences/target_functions".into(),
        "first",
        "",
        Some(json!({"expected_revision":2})),
    )
    .await;
    assert_eq!(status, 200, "{forgotten}");
    let (status, _) = send(
        Method::GET,
        format!("/v1/match-runs/{run}"),
        "first",
        "",
        None,
    )
    .await;
    assert_eq!(status, 404);
    for key in ["public-contact", "contact-after-forget"] {
        let (status, _) = send(
            Method::POST,
            format!("/v1/matches/{trigger_id}/contacts"),
            "first",
            key,
            Some(json!({})),
        )
        .await;
        assert_eq!(status, 404);
    }
    let (status, _) = send(
        Method::POST,
        "/v1/outreach".into(),
        "first",
        "stale-draft",
        Some(draft_input),
    )
    .await;
    assert_eq!(status, 409);

    let (status, extraction) = send(
        Method::POST, "/v1/profile/extractions".into(), "second", "paste-resume",
        Some(json!({"resume_text":"Someone Person\npilot@example.test\nI implemented a background job queue in Rust with retries."})),
    ).await;
    assert_eq!(status, 202, "{extraction}");
    let extraction_id = extraction["extraction_id"].as_str().unwrap();
    let extraction_job = extraction["job_id"].as_str().unwrap();
    let (status, _) = send(
        Method::GET,
        format!("/v1/jobs/{extraction_job}"),
        "first",
        "",
        None,
    )
    .await;
    assert_eq!(status, 404);

    if let (Ok(worker), Ok(scheduler)) = (
        std::env::var("WORKER_API_TOKEN"),
        std::env::var("SCHEDULER_API_TOKEN"),
    ) {
        let call = |path: String, token: &str, worker: &'static str, body: Value| {
            let request = client
                .post(format!("{base}{path}"))
                .bearer_auth(token)
                .header("x-worker-id", worker)
                .json(&body);
            async move {
                let response = request.send().await.unwrap();
                let status = response.status();
                let value = if status == 204 {
                    Value::Null
                } else {
                    response.json::<Value>().await.unwrap()
                };
                (status, value)
            }
        };
        let schedule_path = "/internal/schedules/catalog/queue";
        let date = json!({"day":"2026-01-01"});
        assert_eq!(
            call(schedule_path.into(), &worker, "worker-a", date.clone())
                .await
                .0,
            401
        );
        let queued = call(schedule_path.into(), &scheduler, "unused", date.clone()).await;
        assert_eq!(queued.0, 202, "{}", queued.1);
        assert_eq!(
            queued,
            call(schedule_path.into(), &scheduler, "unused", date).await
        );
        assert_eq!(
            call(
                "/internal/jobs/claim".into(),
                &scheduler,
                "worker-a",
                json!({"kind":"profile_extraction"})
            )
            .await
            .0,
            401
        );
        let (status, claimed) = call(
            "/internal/jobs/claim".into(),
            &worker,
            "worker-a",
            json!({"kind":"profile_extraction"}),
        )
        .await;
        assert_eq!(status, 200, "{claimed}");
        assert_eq!(claimed["job"]["id"], extraction_job);
        let lease = &claimed["job"]["lease_id"];
        let heartbeat = format!("/internal/jobs/{extraction_job}/heartbeat");
        assert_eq!(
            call(
                heartbeat.clone(),
                &worker,
                "worker-b",
                json!({"lease_id":lease})
            )
            .await
            .0,
            409
        );
        assert_eq!(
            call(heartbeat, &worker, "worker-a", json!({"lease_id":lease}))
                .await
                .0,
            200
        );
        let steps = format!("/internal/jobs/{extraction_job}/steps");
        let (status, packet) = call(
            format!("{steps}/packet"),
            &worker,
            "worker-a",
            json!({"lease_id":lease}),
        )
        .await;
        assert_eq!(status, 200, "{packet}");
        assert!(!packet.to_string().contains("Someone Person"));
        assert!(!packet.to_string().contains("pilot@example.test"));
        let passage = &packet["passages"][0];
        assert!(passage["excerpt"].as_str().unwrap().contains("retries"));
        assert_eq!(
            call(
                format!("{steps}/reserve"),
                &worker,
                "worker-a",
                json!({"lease_id":lease,"units":120})
            )
            .await
            .0,
            200
        );
        let finish = format!("/internal/jobs/{extraction_job}/finish");
        let output = json!({"lease_id":lease,"status":"succeeded","actual_units":75,"proposals":[{
            "evidence_id":passage["id"],"statement":"I launched a supercomputer.","excerpt":passage["excerpt"],"claim_type":"project"
        }]});
        let (status, completed) = call(finish.clone(), &worker, "worker-a", output.clone()).await;
        assert_eq!(status, 200, "{completed}");
        assert_eq!(completed["state"], "succeeded_with_fallback");
        assert_eq!(call(finish, &worker, "worker-a", output).await.0, 409);
    }

    let (status, review) = send(Method::GET, "/v1/profile".into(), "second", "", None).await;
    assert_eq!(status, 200, "{review}");
    assert_eq!(review["latest_extraction"]["id"], extraction_id);
    assert_eq!(review["latest_extraction"]["state"], "review_ready");
    let proposal = &review["proposed_claims"][0];
    let (status, accepted) = send(Method::POST,"/v1/profile/versions".into(),"second","review-resume",Some(json!({
        "expected_revision":0,"expected_source_revision":1,"claims":[{"proposal_id":proposal["id"],
            "claim_type":"project","statement":"I implemented queue retries in Rust.","tags":["queues","retries","rust"],"ownership":"I implemented the retry behavior."
        }]
    }))).await;
    assert_eq!(status, 201, "{accepted}");
    assert_eq!(
        accepted["confirmed_version"]["claims"][0]["source"],
        "resume_text"
    );

    if let Ok(admin_url) = std::env::var("PILOT_TEST_ADMIN_DATABASE_URL") {
        let admin = PgPool::connect(&admin_url).await.unwrap();
        let company: Uuid = sqlx::query_scalar(
            "SELECT id FROM zenv.companies WHERE registrable_domain='trigger.dev'",
        )
        .fetch_one(&admin)
        .await
        .unwrap();
        let evidence: Uuid = sqlx::query_scalar(
            "INSERT INTO zenv.evidence (company_id,scope,subject,field,claim,excerpt,publisher,source_tier,final_url,permission_scope,verification_state)
             VALUES ($1,'public','role','listing','Backend internship','Backend internship with queueing experience','Fixture ATS','official',
                'https://example.test/jobs/backend','catalog','verified') RETURNING id"
        ).bind(company).fetch_one(&admin).await.unwrap();
        for (name, country, tags) in [
            ("India backend internship", "in", vec!["queues", "retries"]),
            ("India backend trainee", "in", vec!["queues"]),
            (
                "US-only backend internship",
                "us",
                vec!["queues", "retries"],
            ),
        ] {
            sqlx::query("INSERT INTO zenv.roles (company_id,evidence_id,board,external_id,title,target_function,employment_type,work_mode,countries,apply_url,tags,state)
                VALUES ($1,$2,'fixture',$3,$3,'backend','internship','remote',ARRAY[$4], 'https://example.test/jobs/backend/apply',$5,'open')")
                .bind(company).bind(evidence).bind(name).bind(country).bind(tags).execute(&admin).await.unwrap();
        }
        let (status, preference) = send(
            Method::PUT,
            "/v1/preferences/work_countries".into(),
            "second",
            "",
            Some(json!({
                "expected_revision":0,"value":["in"],"required":true
            })),
        )
        .await;
        assert_eq!(status, 200, "{preference}");
        let (status, matched) = send(Method::POST,"/v1/match-runs".into(),"second","open-roles",Some(json!({
            "profile_version_id":accepted["confirmed_version"]["id"],
            "current_run_preferences":{"exploratory_outreach":{"value":true},"work_countries":{"value":["us"],"required":true}}
        }))).await;
        assert_eq!(status, 202, "{matched}");
        let run = matched["match_run_id"].as_str().unwrap();
        let (status, listing) = send(
            Method::GET,
            format!("/v1/match-runs/{run}"),
            "second",
            "",
            None,
        )
        .await;
        assert_eq!(status, 200, "{listing}");
        let open = listing["open_roles"].as_array().unwrap();
        assert_eq!(open.len(), 1, "{listing}");
        assert_eq!(
            open[0]["selected_role"]["title"],
            "India backend internship"
        );
        assert_eq!(
            open[0]["additional_roles"][0]["title"],
            "India backend trainee"
        );
        assert_eq!(open[0]["additional_roles"].as_array().unwrap().len(), 1);
        assert!(
            listing["cold_outreach"]
                .as_array()
                .unwrap()
                .iter()
                .all(|c| c["company"]["id"] != open[0]["company"]["id"])
        );
        let (status, note) = send(
            Method::POST,
            "/v1/outreach".into(),
            "second",
            "application-note",
            Some(json!({
                "match_id":open[0]["id"],"evidence_ids":open[0]["evidence_ids"],
                "recipient":{"type":"official_application","role_id":open[0]["selected_role"]["id"]}
            })),
        )
        .await;
        assert_eq!(status, 201, "{note}");
        assert_eq!(note["recipient"]["channel"], "url");

        sqlx::query("UPDATE zenv.roles SET state='closed' WHERE board='fixture' AND external_id='India backend trainee'")
            .execute(&admin).await.unwrap();
        let (status, listing) = send(
            Method::GET,
            format!("/v1/match-runs/{run}"),
            "second",
            "",
            None,
        )
        .await;
        assert_eq!(status, 200, "{listing}");
        assert_eq!(listing["open_roles"][0]["additional_roles"], json!([]));
    }

    let mut pdf = lopdf::Document::with_version("1.5");
    let pages = pdf.new_object_id();
    let font = pdf
        .add_object(lopdf::dictionary! {"Type"=>"Font","Subtype"=>"Type1","BaseFont"=>"Helvetica"});
    let content = pdf.add_object(lopdf::Stream::new(
        lopdf::Dictionary::new(),
        b"BT /F1 12 Tf 10 30 Td (I built a webhook delivery system with retries.) Tj ET".to_vec(),
    ));
    let page = pdf.add_object(lopdf::dictionary! {
        "Type"=>"Page","Parent"=>pages,"MediaBox"=>vec![0.into(),0.into(),612.into(),792.into()],
        "Contents"=>content,"Resources"=>lopdf::dictionary!{"Font"=>lopdf::dictionary!{"F1"=>font}}
    });
    pdf.objects.insert(
        pages,
        lopdf::Object::Dictionary(lopdf::dictionary! {
            "Type"=>"Pages","Kids"=>vec![lopdf::Object::Reference(page)],"Count"=>1
        }),
    );
    let catalog = pdf.add_object(lopdf::dictionary! {"Type"=>"Catalog","Pages"=>pages});
    pdf.trailer.set("Root", catalog);
    let mut bytes = Vec::new();
    pdf.save_to(&mut bytes).unwrap();
    let boundary = "zenv-pdf-endpoint-test";
    let mut upload = format!("--{boundary}\r\nContent-Disposition: form-data; name=\"resume_pdf\"; filename=\"resume.pdf\"\r\nContent-Type: application/pdf\r\n\r\n").into_bytes();
    upload.extend(bytes);
    upload.extend(format!("\r\n--{boundary}--\r\n").bytes());
    let pdf_response = client
        .post(format!("{base}/v1/profile/extractions"))
        .bearer_auth("second")
        .header("Idempotency-Key", "pdf-review")
        .header(
            "Content-Type",
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(upload)
        .send()
        .await
        .unwrap();
    let status = pdf_response.status();
    let body: Value = pdf_response.json().await.unwrap();
    assert_eq!(status, 202, "{body}");
    assert_eq!(body["source_revision"], 2);

    let (status, deletion) = send(
        Method::POST,
        "/v1/profile/deletion".into(),
        "first",
        "delete",
        Some(json!({"confirm":true})),
    )
    .await;
    assert_eq!(status, 202, "{deletion}");
    let (status, _) = send(Method::GET, "/v1/profile".into(), "first", "", None).await;
    assert_eq!(status, 404);
    let (status, _) = send(Method::GET, format!("/v1/jobs/{job}"), "first", "", None).await;
    assert_eq!(status, 404);
    let delete_job = deletion["job_id"].as_str().unwrap();
    let (status, completed) = send(
        Method::GET,
        format!("/v1/jobs/{delete_job}"),
        "first",
        "",
        None,
    )
    .await;
    assert_eq!(status, 200, "{completed}");
    assert_eq!(completed["state"], "succeeded");
    let public: i64 = sqlx::query_scalar("SELECT count(*) FROM zenv.companies")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(public, 3);
    let retained: i64 = sqlx::query_scalar("SELECT count(*) FROM zenv.evidence WHERE owner_id = (SELECT id FROM zenv.candidates WHERE auth_user_id = $1)")
        .bind(first_user).fetch_one(&db).await.unwrap();
    assert_eq!(retained, 0);
}
