use std::{collections::BTreeSet, env, sync::LazyLock, time::Duration};

use chrono::Utc;
use reqwest::{Client, Url, header};
use scraper::{Html, Selector};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::{
    error::{ApiError, Result},
    jobs,
    matching::DiscoveryCoverage,
    sources,
};

pub(crate) fn configured() -> bool {
    ["LANGSEARCH_API_KEY", "TAVILY_API_KEY"]
        .into_iter()
        .any(|key| env::var(key).is_ok_and(|v| !v.is_empty()))
}

fn http() -> Result<Client> {
    Client::builder()
        .timeout(Duration::from_secs(8))
        .redirect(reqwest::redirect::Policy::none())
        .user_agent("Zenv/0.1")
        .build()
        .map_err(|_| ApiError::unavailable())
}

async fn search(provider: &str, query: &str) -> Result<Vec<Url>> {
    let (url, body, key) = if provider == "langsearch" {
        (
            "https://api.langsearch.com/v1/web-search",
            json!({"query":query,"count":8}),
            "LANGSEARCH_API_KEY",
        )
    } else {
        (
            "https://api.tavily.com/search",
            json!({"query":query,"max_results":8,"search_depth":"basic","include_answer":false}),
            "TAVILY_API_KEY",
        )
    };
    let key = env::var(key)
        .ok()
        .filter(|key| !key.is_empty())
        .ok_or_else(ApiError::unavailable)?;
    let response = http()?
        .post(url)
        .bearer_auth(key)
        .json(&body)
        .send()
        .await
        .map_err(|_| ApiError::unavailable())?;
    if !response.status().is_success() {
        return Err(ApiError::unavailable());
    }
    let result: Value = serde_json::from_slice(&sources::limited_body(response, 192 * 1024).await?)
        .map_err(|_| ApiError::unavailable())?;
    let results = if provider == "langsearch" {
        result
            .pointer("/data/webPages/value")
            .or_else(|| result.pointer("/webPages/value"))
    } else {
        result.get("results")
    };
    Ok(results
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|entry| sources::public_url(entry.get("url")?.as_str()?).ok())
        .take(8)
        .collect())
}

fn domain(url: &Url) -> Option<&str> {
    psl::domain_str(url.domain()?.trim_end_matches('.'))
}

static GITHUB_LINKS: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("a[href]").expect("static link selector"));

fn github_anchors(bytes: &[u8]) -> Vec<String> {
    let document = Html::parse_document(&String::from_utf8_lossy(bytes));
    let mut names = BTreeSet::new();
    document
        .select(&GITHUB_LINKS)
        .filter_map(|link| {
            let url = Url::parse(link.value().attr("href")?).ok()?;
            if url.scheme() != "https" || url.host_str() != Some("github.com") {
                return None;
            }
            let account = url.path_segments()?.next()?;
            if !(1..=39).contains(&account.len())
                || !account
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                || !names.insert(account.to_ascii_lowercase())
            {
                return None;
            }
            Some(account.to_owned())
        })
        .take(2)
        .collect()
}

#[derive(Deserialize)]
struct Organization {
    login: String,
    name: Option<String>,
    blog: Option<String>,
    #[serde(rename = "type")]
    kind: String,
}

async fn corroborate(bytes: &[u8], canonical: &str) -> Result<Option<Organization>> {
    for name in github_anchors(bytes) {
        let response = http()?
            .get(format!("https://api.github.com/orgs/{name}"))
            .header(header::ACCEPT, "application/vnd.github+json")
            .send()
            .await
            .map_err(|_| ApiError::unavailable())?;
        if !response.status().is_success() {
            continue;
        }
        let organization: Organization =
            serde_json::from_slice(&sources::limited_body(response, 64 * 1024).await?)
                .map_err(|_| ApiError::unavailable())?;
        if organization.kind == "Organization"
            && organization.login.eq_ignore_ascii_case(&name)
            && organization
                .blog
                .as_deref()
                .and_then(|blog| sources::public_url(blog).ok())
                .as_ref()
                .and_then(domain)
                == Some(canonical)
        {
            return Ok(Some(organization));
        }
    }
    Ok(None)
}

async fn reader(url: &Url) -> Result<Vec<String>> {
    let mut url = url.clone();
    url.set_query(None);
    let target = format!("https://r.jina.ai/{url}");
    let mut request = http()?.get(target).header("X-Return-Format", "text");
    if let Ok(key) = env::var("JINA_READER_KEY") {
        request = request.bearer_auth(key);
    }
    let response = request.send().await.map_err(|_| ApiError::unavailable())?;
    if !response.status().is_success() {
        return Err(ApiError::unavailable());
    }
    Ok(sources::visible_sections(
        &sources::limited_body(response, 256 * 1024).await?,
    ))
}

struct Verified {
    canonical: String,
    homepage: Url,
    organization: Organization,
    proof_url: Url,
    excerpt: String,
    tags: Vec<String>,
}

async fn verify(url: Url, expected: &BTreeSet<&str>) -> Result<Option<Verified>> {
    let Some(canonical) = domain(&url).map(str::to_owned) else {
        return Ok(None);
    };
    // Multi-tenant, code-hosting, and social publishing domains cannot establish a startup's identity.
    if matches!(
        canonical.as_str(),
        "github.com"
            | "gitlab.com"
            | "linkedin.com"
            | "producthunt.com"
            | "medium.com"
            | "substack.com"
            | "google.com"
            | "youtube.com"
            | "reddit.com"
            | "wikipedia.org"
    ) {
        return Ok(None);
    }
    let mut home = url.clone();
    home.set_path("/");
    home.set_query(None);
    let (home, body) = sources::fetch_public(home).await?;
    if domain(&home) != Some(&canonical) {
        return Ok(None);
    }
    let Some(organization) = corroborate(&body, &canonical).await? else {
        return Ok(None);
    };
    let mut sections = sources::visible_sections(&body);
    if sections.iter().map(String::len).sum::<usize>() < 400
        && let Ok(content) = reader(&home).await
    {
        sections.extend(content);
    }
    let mut proof_url = home.clone();
    let mut best = best_excerpt(sections, expected);
    if best.is_none()
        && url.path() != "/"
        && let Ok((final_url, content)) = sources::fetch_public(url).await
        && domain(&final_url) == Some(&canonical)
    {
        best = best_excerpt(sources::visible_sections(&content), expected);
        proof_url = final_url;
    }
    Ok(best.map(|(excerpt, tags)| Verified {
        canonical,
        homepage: home,
        organization,
        proof_url,
        excerpt,
        tags,
    }))
}

fn best_excerpt(sections: Vec<String>, expected: &BTreeSet<&str>) -> Option<(String, Vec<String>)> {
    sections
        .into_iter()
        .filter(|line| (65..=650).contains(&line.len()))
        .filter_map(|excerpt| {
            let tags = sources::work_tags(&excerpt);
            let count = tags
                .iter()
                .filter(|tag| expected.contains(tag.as_str()))
                .count();
            (count > 0).then_some((count, excerpt, tags))
        })
        .max_by_key(|(count, _, _)| *count)
        .map(|(_, excerpt, tags)| (excerpt, tags))
}

async fn known(db: &mut PgConnection, domain: &str) -> Result<bool> {
    Ok(sqlx::query_scalar("SELECT EXISTS (SELECT FROM zenv.companies WHERE registrable_domain = $1
        UNION ALL SELECT FROM zenv.domain_aliases WHERE domain = $1 AND valid_from <= current_date AND (valid_until IS NULL OR valid_until >= current_date))")
        .bind(domain).fetch_one(db).await?)
}

async fn publish(db: &mut PgConnection, verified: Verified) -> Result<bool> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1), 35)")
        .bind(&verified.canonical)
        .execute(&mut *db)
        .await?;
    if known(db, &verified.canonical).await? {
        return Ok(false);
    }
    let company_name = verified
        .organization
        .name
        .as_deref()
        .unwrap_or(&verified.organization.login);
    let name: String = company_name.trim().chars().take(100).collect();
    let company: Option<Uuid> = sqlx::query_scalar("INSERT INTO zenv.companies
        (canonical_name,registrable_domain,website_url,status,checked_at) VALUES ($1,$2,$3,'active',now())
        ON CONFLICT (registrable_domain) WHERE NOT shared_domain_exception DO NOTHING RETURNING id")
        .bind(name).bind(&verified.canonical).bind(verified.homepage.as_str()).fetch_optional(&mut *db).await?;
    let Some(company) = company else {
        return Ok(false);
    };
    let functions: Vec<_> = verified
        .tags
        .iter()
        .filter(|tag| matches!(tag.as_str(), "backend" | "frontend"))
        .collect();
    let sector = verified
        .excerpt
        .to_lowercase()
        .contains("developer tools")
        .then_some("developer tools");
    let evidence: Uuid = sqlx::query_scalar("INSERT INTO zenv.evidence
        (company_id,scope,subject,field,claim,excerpt,publisher,source_tier,original_url,final_url,content_hash,permission_scope,verification_state,parser_version,source_attributes)
        VALUES ($1,'public','company','product',$2,$3,$4,'official',$5,$5,$6,'catalog','verified','discovery-v1',$7) RETURNING id")
        .bind(company).bind(&verified.excerpt).bind(&verified.excerpt).bind(&verified.canonical)
        .bind(verified.proof_url.as_str()).bind(format!("{:x}", Sha256::digest(&verified.excerpt)))
        .bind(json!({"tags":verified.tags,"functions":functions,"sector":sector,
            "identity_anchor":format!("https://github.com/{}", verified.organization.login)}))
        .fetch_one(&mut *db).await?;
    sqlx::query("UPDATE zenv.companies SET identity_evidence_id=$2 WHERE id=$1")
        .bind(company)
        .bind(evidence)
        .execute(db)
        .await?;
    Ok(true)
}

pub(crate) async fn search_catalog(
    db: &mut PgConnection,
    job: Uuid,
    tags: &[String],
    desired: usize,
    coverage: &DiscoveryCoverage<'_>,
) -> Result<&'static str> {
    let vocabulary: BTreeSet<_> = sources::WORK_TERMS.iter().map(|(tag, _)| *tag).collect();
    let expected: BTreeSet<_> = tags
        .iter()
        .map(String::as_str)
        .filter(|tag| vocabulary.contains(tag))
        .take(8)
        .collect();
    if expected.is_empty() {
        return Ok("no_public_search_terms");
    }
    let query = format!(
        "{} startup developer tools official product documentation",
        expected
            .iter()
            .take(4)
            .map(|tag| format!("\"{tag}\""))
            .collect::<Vec<_>>()
            .join(" OR ")
    );
    let mut new = 0;
    let mut qualified = 0;
    let mut attempted = false;
    let mut worked = false;
    let mut seen = BTreeSet::new();
    for (provider, key) in [
        ("langsearch", "LANGSEARCH_API_KEY"),
        ("tavily", "TAVILY_API_KEY"),
    ] {
        if env::var(key).ok().is_none_or(|key| key.is_empty()) {
            continue;
        }
        let lease = Uuid::new_v4();
        match jobs::reserve(db, job, lease, provider, 1).await {
            Ok(_) => {}
            Err(error) if error.is_rate_limit() => continue,
            Err(error) => return Err(error),
        }
        attempted = true;
        let results = search(provider, &query).await;
        // A timed-out call may still have spent a provider credit.
        sqlx::query(
            "UPDATE zenv.provider_usage SET actual_units=1 WHERE job_id=$1 AND lease_id=$2",
        )
        .bind(job)
        .bind(lease)
        .execute(&mut *db)
        .await?;
        let Ok(results) = results else {
            continue;
        };
        worked = true;
        let mut unknown: Vec<Url> = Vec::new();
        for url in results {
            let Some(host) = domain(&url) else {
                continue;
            };
            if seen.insert(host.to_owned()) && !known(db, host).await? {
                unknown.push(url);
            }
        }
        let mut tasks = tokio::task::JoinSet::new();
        for url in unknown.into_iter().take(3) {
            let tags = expected
                .iter()
                .map(|tag| (*tag).to_owned())
                .collect::<Vec<_>>();
            tasks.spawn(async move {
                let requested = tags.iter().map(String::as_str).collect();
                tokio::time::timeout(Duration::from_secs(12), verify(url, &requested)).await
            });
        }
        while let Some(result) = tasks.join_next().await {
            if let Ok(Ok(Ok(Some(verified)))) = result {
                new += usize::from(publish(db, verified).await?);
            }
        }
        if new > 0 {
            qualified = coverage.count(db).await?;
        }
        if qualified >= desired {
            break;
        }
    }
    Ok(if qualified > 0 {
        "live_discovery_verified"
    } else if new > 0 {
        "no_new_qualified_companies"
    } else if worked {
        "no_new_verified_companies"
    } else if attempted {
        "providers_unavailable"
    } else {
        "provider_budget_unavailable"
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LeverPosting {
    id: String,
    text: String,
    description_plain: Option<String>,
    hosted_url: String,
    apply_url: String,
    categories: LeverCategories,
    workplace_type: Option<String>,
}
#[derive(Default, Deserialize)]
struct LeverCategories {
    location: Option<String>,
    commitment: Option<String>,
}

async fn lever(board: &str) -> Result<Vec<LeverPosting>> {
    if board.is_empty()
        || !board
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return Err(ApiError::unavailable());
    }
    let response = http()?
        .get(format!(
            "https://api.lever.co/v0/postings/{board}?mode=json&limit=100"
        ))
        .send()
        .await
        .map_err(|_| ApiError::unavailable())?;
    if !response.status().is_success() {
        return Err(ApiError::unavailable());
    }
    serde_json::from_slice(&sources::limited_body(response, 2 * 1024 * 1024).await?)
        .map_err(|_| ApiError::unavailable())
}
async fn record_posting(
    db: &mut PgConnection,
    company: Uuid,
    board: &str,
    posting: LeverPosting,
) -> Result<()> {
    let Ok(url) = sources::public_url(&posting.hosted_url) else {
        return Ok(());
    };
    let Ok(apply) = sources::public_url(&posting.apply_url) else {
        return Ok(());
    };
    for route in [&url, &apply] {
        if route.host_str() != Some("jobs.lever.co")
            || route.path_segments().and_then(|mut path| path.next()) != Some(board)
        {
            return Ok(());
        }
    }
    let mut proof = posting.text.clone();
    if let Some(description) = posting.description_plain.as_ref() {
        proof.push_str(". ");
        proof.push_str(
            &description
                .split_whitespace()
                .take(95)
                .collect::<Vec<_>>()
                .join(" "),
        );
    }
    let excerpt: String = proof.trim().chars().take(650).collect();
    if excerpt.is_empty() {
        return Ok(());
    }
    let tags = sources::work_tags(&proof);
    let board_key = format!("lever:{board}");
    let digest = format!("{:x}", Sha256::digest(&excerpt));
    let old: Option<(Uuid, Option<String>)> = sqlx::query_as("SELECT e.id,e.content_hash
        FROM zenv.roles r JOIN zenv.evidence e ON e.id=r.evidence_id WHERE r.board=$1 AND r.external_id=$2")
        .bind(&board_key).bind(&posting.id).fetch_optional(&mut *db).await?;
    let evidence_id: Uuid = if let Some((id, _)) = old
        .as_ref()
        .filter(|(_, hash)| hash.as_ref() == Some(&digest))
    {
        *id
    } else {
        sqlx::query_scalar("INSERT INTO zenv.evidence (company_id,scope,subject,field,claim,excerpt,publisher,source_tier,original_url,final_url,
            content_hash,permission_scope,verification_state,parser_version,supersedes_id)
            VALUES ($1,'public','role','listing',$2,$3,'Employer job board','official',$4,$4,$5,'catalog','verified','lever-v1',$6) RETURNING id")
            .bind(company).bind(&posting.text).bind(&excerpt).bind(url.as_str()).bind(digest).bind(old.as_ref().map(|(id,_)| id))
            .fetch_one(&mut *db).await?
    };
    let work_mode = match posting.workplace_type.as_deref() {
        Some("remote") => Some("remote"),
        Some("hybrid") => Some("hybrid"),
        Some("on-site" | "onsite") => Some("on-site"),
        _ => None,
    };
    let title = posting.text.to_lowercase();
    let target_function = if title.contains("backend") || title.contains("back-end") {
        Some("backend")
    } else if title.contains("frontend") || title.contains("front-end") {
        Some("frontend")
    } else {
        None
    };
    let level = if title.contains("intern") {
        Some("intern")
    } else if title.contains("senior") {
        Some("senior")
    } else {
        None
    };
    let employment = posting
        .categories
        .commitment
        .as_deref()
        .map(|value| value.trim().to_lowercase());
    sqlx::query("INSERT INTO zenv.roles (company_id,evidence_id,board,external_id,title,target_function,level,employment_type,location,
        work_mode,apply_url,tags,state) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,'open')
        ON CONFLICT (board,external_id) DO UPDATE SET evidence_id=excluded.evidence_id,title=excluded.title,
            target_function=excluded.target_function,level=excluded.level,employment_type=excluded.employment_type,
            location=excluded.location,work_mode=excluded.work_mode,apply_url=excluded.apply_url,tags=excluded.tags,
            state='open',last_seen_at=now(),missing_scans=0 WHERE zenv.roles.company_id=excluded.company_id")
        .bind(company).bind(evidence_id).bind(board_key).bind(posting.id).bind(posting.text).bind(target_function)
        .bind(level).bind(employment).bind(posting.categories.location).bind(work_mode).bind(apply.as_str()).bind(tags).execute(db).await?;
    Ok(())
}

pub(crate) async fn refresh(db: &mut PgConnection) -> Result<Value> {
    let boards: Vec<(Uuid,String)> = sqlx::query_as(
        "SELECT company_id, external_id FROM zenv.source_identities WHERE source_type='lever_board' AND evidence_id IS NOT NULL
         ORDER BY external_id LIMIT 6"
    ).fetch_all(&mut *db).await?;
    let mut successful = 0;
    for (company, board) in boards {
        let attempt = Utc::now();
        let (complete, status) = match lever(&board).await {
            Ok(postings) => {
                let complete = postings.len() < 100;
                for posting in postings {
                    record_posting(db, company, &board, posting).await?;
                }
                if complete {
                    // Transaction time is fixed for a refresh. Every seen posting has last_seen_at = now().
                    sqlx::query(
                        "UPDATE zenv.roles SET missing_scans=missing_scans+1,
                        state=CASE WHEN missing_scans>=1 THEN 'closed' ELSE state END
                        WHERE company_id=$1 AND board=$2 AND state='open' AND last_seen_at < now()",
                    )
                    .bind(company)
                    .bind(format!("lever:{board}"))
                    .execute(&mut *db)
                    .await?;
                }
                successful += 1;
                (complete, "success")
            }
            Err(_) => (false, "unavailable"),
        };
        sqlx::query("INSERT INTO zenv.source_scans (adapter,scope,source_key,last_attempt_at,last_success_at,complete,response_status)
            VALUES ('lever','catalog',$1,$2,CASE WHEN $4='success' THEN $2 ELSE NULL END,$3,$4)
            ON CONFLICT (adapter,scope,source_key) DO UPDATE SET last_attempt_at=excluded.last_attempt_at,
                last_success_at=coalesce(excluded.last_success_at,zenv.source_scans.last_success_at),
                complete=excluded.complete,response_status=excluded.response_status")
            .bind(board).bind(attempt).bind(complete).bind(status).execute(&mut *db).await?;
    }
    Ok(
        json!({"status":if successful>0 {"refreshed"} else {"saved_catalog"},"successful_scans":successful}),
    )
}

#[derive(Clone)]
struct ContactProof {
    excerpt: String,
    url: Url,
    label: &'static str,
    purpose: &'static str,
    channel: &'static str,
    address: String,
}

fn public_contact(
    body: &[u8],
    url: &Url,
    canonical: &str,
    intent: Option<&str>,
) -> Option<ContactProof> {
    let document = Html::parse_document(&String::from_utf8_lossy(body));
    let desired = intent.unwrap_or("work_inquiries");
    for link in document.select(&GITHUB_LINKS) {
        let Some(address) = link
            .value()
            .attr("href")
            .and_then(|href| href.strip_prefix("mailto:"))
        else {
            continue;
        };
        let address = address.split('?').next().unwrap_or("");
        let Some((local, host)) = address.split_once('@') else {
            continue;
        };
        if host != canonical
            || !matches!(
                local.to_ascii_lowercase().as_str(),
                "careers" | "jobs" | "recruiting" | "recruitment" | "talent"
            )
        {
            continue;
        }
        if !matches!(desired, "work_inquiries" | "applications") {
            continue;
        }
        return Some(ContactProof {
            excerpt: address.to_owned(),
            url: url.clone(),
            label: "Published recruiting email",
            purpose: if desired == "applications" {
                "applications"
            } else {
                "work_inquiries"
            },
            channel: "email",
            address: address.to_owned(),
        });
    }
    static FORM: LazyLock<Selector> =
        LazyLock::new(|| Selector::parse("form").expect("static form selector"));
    if !matches!(intent, None | Some("general_inquiries"))
        || document.select(&FORM).next().is_none()
    {
        return None;
    }
    let excerpt = sources::visible_sections(body).into_iter().find(|line| {
        matches!(
            line.to_lowercase().trim_end_matches(['!', '.']),
            "contact us" | "get in touch"
        )
    })?;
    Some(ContactProof {
        excerpt,
        url: url.clone(),
        label: "Official general inquiry form",
        purpose: "general_inquiries",
        channel: "url",
        address: url.to_string(),
    })
}

pub(crate) async fn lookup_contact(
    db: &mut PgConnection,
    company: Uuid,
    intent: Option<&str>,
) -> Result<Option<Value>> {
    let stored: (String, String) =
        sqlx::query_as("SELECT website_url,registrable_domain FROM zenv.companies WHERE id=$1")
            .bind(company)
            .fetch_one(&mut *db)
            .await?;
    let (website, canonical) = stored;
    let key = format!("{company}/{}", intent.unwrap_or("default"));
    let mut home = sources::public_url(&website)?;
    if domain(&home) != Some(&canonical) {
        return Ok(None);
    }
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1),36)")
        .bind(&key)
        .execute(&mut *db)
        .await?;
    let recent: bool = sqlx::query_scalar(
        "SELECT exists(SELECT FROM zenv.source_scans WHERE adapter='public_contact'
        AND scope='catalog' AND source_key=$1 AND last_attempt_at > now() - interval '12 hours')",
    )
    .bind(&key)
    .fetch_one(&mut *db)
    .await?;
    if recent {
        return Ok(None);
    }
    home.set_query(None);
    for path in ["/careers", "/contact"] {
        home.set_path(path);
        let Ok((url, body)) = sources::fetch_public(home.clone()).await else {
            continue;
        };
        if domain(&url) != Some(&canonical) {
            continue;
        }
        let Some(proof) = public_contact(&body, &url, &canonical, intent) else {
            continue;
        };
        let evidence: Uuid = sqlx::query_scalar(
            "INSERT INTO zenv.evidence (company_id,scope,subject,field,claim,excerpt,publisher,source_tier,original_url,final_url,
                permission_scope,verification_state,parser_version) VALUES ($1,'public','company','contact',$2,$3,$4,'official',$5,$6,
                'catalog','verified','discovery-v1') RETURNING id"
        ).bind(company).bind(proof.label).bind(proof.excerpt).bind(&canonical)
            .bind(home.as_str()).bind(proof.url.as_str()).fetch_one(&mut *db).await?;
        let contact: Value = sqlx::query_scalar(
            "INSERT INTO zenv.contacts (company_id,evidence_id,label,purpose,channel,address,provenance,checked_at)
             VALUES ($1,$2,$3,$4,$5,$6,'public',now())
             RETURNING jsonb_build_object('id',id,'label',label,'purpose',purpose,'channel',channel,'address',address,
                'provenance',provenance,'mailbox_status',mailbox_status,'evidence_id',evidence_id,'last_checked_at',checked_at)"
        ).bind(company).bind(evidence).bind(proof.label).bind(proof.purpose).bind(proof.channel)
            .bind(proof.address).fetch_one(&mut *db).await?;
        return Ok(Some(contact));
    }
    sqlx::query("INSERT INTO zenv.source_scans (adapter,scope,source_key,response_status)
        VALUES ('public_contact','catalog',$1,'no_public_route')
        ON CONFLICT (adapter,scope,source_key) DO UPDATE SET last_attempt_at=now(),response_status=excluded.response_status")
        .bind(key).execute(db).await?;
    Ok(None)
}
