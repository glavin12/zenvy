use std::{
    net::{IpAddr, SocketAddr},
    sync::LazyLock,
    time::Duration,
};

use reqwest::{Client, Response, Url, header};
use scraper::{Html, Selector};

use crate::error::{ApiError, Result};

const MAX_PAGE_BYTES: usize = 768 * 1024;

pub(crate) fn public_url(input: &str) -> Result<Url> {
    let mut url =
        Url::parse(input).map_err(|_| ApiError::invalid("url", "Enter a public HTTPS URL."))?;
    if url.scheme() != "https"
        || url.port_or_known_default() != Some(443)
        || !url.username().is_empty()
        || url.password().is_some()
        || url.domain().is_none()
    {
        return Err(ApiError::invalid(
            "url",
            "Enter a public HTTPS URL with a domain name.",
        ));
    }
    let domain = url.domain().unwrap_or_default().trim_end_matches('.');
    if !domain.contains('.')
        || domain.ends_with(".local")
        || domain.ends_with(".localhost")
        || domain.ends_with(".internal")
        || domain.ends_with(".onion")
    {
        return Err(ApiError::invalid(
            "url",
            "Enter a public HTTPS URL with a domain name.",
        ));
    }
    url.set_fragment(None);
    Ok(url)
}

fn public_address(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            !matches!(
                (a, b, c),
                (0 | 10 | 127 | 224..=255, _, _)
                    | (100, 64..=127, _)
                    | (169, 254, _)
                    | (172, 16..=31, _)
                    | (192, 0, 0 | 2)
                    | (192, 88, 99)
                    | (192, 168, _)
                    | (198, 18 | 19, _)
                    | (198, 51, 100)
                    | (203, 0, 113)
            )
        }
        IpAddr::V6(ip) => {
            let [a, b, _, _, _, _, _, _] = ip.segments();
            (a & 0xe000 == 0x2000)
                && !matches!(
                    (a, b),
                    (0x2001, 0..=0x1ff | 0xdb8) | (0x2002, _) | (0x3fff, _)
                )
        }
    }
}

pub(crate) async fn limited_body(mut response: Response, limit: usize) -> Result<Vec<u8>> {
    if response
        .content_length()
        .is_some_and(|length| length > limit as u64)
    {
        return Err(ApiError::unavailable());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| ApiError::unavailable())?
    {
        if bytes.len() + chunk.len() > limit {
            return Err(ApiError::unavailable());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

pub(crate) async fn fetch_public(mut url: Url) -> Result<(Url, Vec<u8>)> {
    for _ in 0..=3 {
        url = public_url(url.as_str())?;
        let domain = url.domain().ok_or_else(ApiError::unavailable)?;
        let addrs: Vec<SocketAddr> = tokio::time::timeout(
            Duration::from_secs(2),
            tokio::net::lookup_host((domain, 443)),
        )
        .await
        .map_err(|_| ApiError::unavailable())?
        .map_err(|_| ApiError::unavailable())?
        .collect();
        if addrs.is_empty() || addrs.iter().any(|addr| !public_address(addr.ip())) {
            return Err(ApiError::invalid(
                "url",
                "The URL must resolve to a public address.",
            ));
        }
        let client = Client::builder()
            .timeout(Duration::from_secs(6))
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .resolve_to_addrs(domain, &addrs)
            .user_agent("Zenv/0.1")
            .build()
            .map_err(|_| ApiError::unavailable())?;
        let response = client
            .get(url.clone())
            .send()
            .await
            .map_err(|_| ApiError::unavailable())?;
        if response.status().is_redirection() {
            let location = response
                .headers()
                .get(header::LOCATION)
                .and_then(|header| header.to_str().ok())
                .ok_or_else(ApiError::unavailable)?;
            url = url.join(location).map_err(|_| ApiError::unavailable())?;
            continue;
        }
        if !response.status().is_success() {
            return Err(ApiError::unavailable());
        }
        let content = response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|header| header.to_str().ok())
            .unwrap_or("");
        if !content.starts_with("text/html") && !content.starts_with("text/plain") {
            return Err(ApiError::unavailable());
        }
        return Ok((url, limited_body(response, MAX_PAGE_BYTES).await?));
    }
    Err(ApiError::unavailable())
}

static SECTIONS: LazyLock<Selector> = LazyLock::new(|| {
    Selector::parse("title, main h1, main h2, h1, h2, h3, p, li").expect("static HTML selector")
});

pub(crate) fn visible_sections(body: &[u8]) -> Vec<String> {
    let data = String::from_utf8_lossy(body);
    let document = Html::parse_document(&data);
    let sections: Vec<_> = document
        .select(&SECTIONS)
        .filter(|element| {
            !element
                .ancestors()
                .filter_map(scraper::ElementRef::wrap)
                .any(|parent| {
                    matches!(
                        parent.value().name(),
                        "nav" | "aside" | "footer" | "script" | "style" | "template" | "noscript"
                    ) || parent.value().attr("hidden").is_some()
                        || parent.value().attr("aria-hidden") == Some("true")
                })
        })
        .filter_map(|element| {
            let value = element.text().collect::<Vec<_>>().join(" ");
            let text = value.split_whitespace().collect::<Vec<_>>().join(" ");
            (!text.is_empty()).then(|| text.chars().take(700).collect())
        })
        .take(90)
        .collect();
    if sections.is_empty() && !data.contains('<') {
        return data
            .lines()
            .take(90)
            .map(|line| line.chars().take(700).collect())
            .collect();
    }
    sections
}

pub(crate) const WORK_TERMS: &[(&str, &[&str])] = &[
    ("api", &["api", "apis", "rest", "graphql"]),
    ("api testing", &["api testing", "api tests", "http testing"]),
    (
        "background jobs",
        &[
            "background jobs",
            "background tasks",
            "worker queue",
            "job queue",
        ],
    ),
    ("queues", &["queue", "queues", "rabbitmq", "sqs"]),
    ("retries", &["retry", "retries", "backoff"]),
    (
        "webhook delivery",
        &["webhook", "webhooks", "webhook delivery"],
    ),
    (
        "event processing",
        &[
            "event processing",
            "event driven",
            "event-driven",
            "event streaming",
        ],
    ),
    ("testing", &["testing", "integration tests", "unit tests"]),
    (
        "observability",
        &["observability", "tracing", "monitoring", "metrics"],
    ),
    (
        "databases",
        &[
            "database",
            "databases",
            "postgresql",
            "postgres",
            "sql",
            "mysql",
            "redis",
        ],
    ),
    ("rust", &["rust", "axum", "tokio"]),
    ("python", &["python", "django", "fastapi"]),
    ("typescript", &["typescript"]),
    ("javascript", &["javascript", "node.js", "nodejs"]),
    ("frontend", &["frontend", "react", "next.js"]),
    (
        "backend",
        &["backend", "server-side", "backend engineering"],
    ),
    (
        "infrastructure",
        &["infrastructure", "terraform", "kubernetes", "docker"],
    ),
    (
        "documentation",
        &[
            "documentation",
            "tutorial",
            "developer education",
            "technical writing",
        ],
    ),
    (
        "security",
        &["security", "authentication", "oauth", "authorization"],
    ),
    (
        "machine learning",
        &["machine learning", "model evaluation", "pytorch"],
    ),
];

pub(crate) fn work_tags(text: &str) -> Vec<String> {
    let lowercase = text.to_lowercase();
    WORK_TERMS
        .iter()
        .filter(|(_, aliases)| {
            aliases.iter().any(|alias| {
                lowercase.match_indices(alias).any(|(start, word)| {
                    let before = lowercase[..start]
                        .chars()
                        .next_back()
                        .is_some_and(char::is_alphanumeric);
                    let after = lowercase[start + word.len()..]
                        .chars()
                        .next()
                        .is_some_and(char::is_alphanumeric);
                    !before && !after
                })
            })
        })
        .map(|(canonical, _)| (*canonical).to_owned())
        .take(10)
        .collect()
}
