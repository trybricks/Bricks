//! bricks-web against local servers only: no public network, no billing.
//!
//! The test server is explicitly allowed by `web.fetch.allow_private`
//! (`127.0.0.1`), the exception a public configuration does not have.

use bricks_testkit::{Length, Reply, TestServer};
use bricks_web::config::{ProviderKind, Secret, WebConfig};
use bricks_web::extract::{self, DocKind, Source, Strategy, Unreadable};
use bricks_web::fetch::{FetchError, Fetcher};
use bricks_web::policy::PolicyError;
use bricks_web::rank::{self, Relevance};
use bricks_web::search::{SearchError, Searcher};
use bricks_web::store::WebStore;
use bricks_web::{PageError, ResearchOptions, WebContext, chunk};
use std::io::Write;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use url::Url;

fn fixture(path: &str) -> String {
    std::fs::read_to_string(format!(
        "{}/tests/fixtures/{path}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap()
}

fn local_config() -> WebConfig {
    let mut c = WebConfig::default();
    c.search.fallback.clear();
    c.fetch.allow_private = vec!["127.0.0.1".into()];
    c.fetch.page_timeout = Duration::from_millis(800);
    c.search.timeout = Duration::from_millis(800);
    c
}

fn endpoint(server: &TestServer, kind: ProviderKind, path: &str, c: &mut WebConfig) {
    let p = c
        .search
        .providers
        .iter_mut()
        .find(|p| p.kind == kind)
        .unwrap();
    p.endpoint = Url::parse(&server.url(path)).unwrap();
    if kind.needs_key() {
        p.api_key_env = Some(format!("{}_KEY", kind.name().to_uppercase()));
        p.api_key = Some(Secret::new(format!("secret-{}", kind.name())));
    }
}

// ─── Search ──────────────────────────────────────────────────────────────────

#[tokio::test]
async fn duckduckgo_results_empty_challenge_and_unknown_pages_are_told_apart() {
    let server = TestServer::start(|req| async move {
        let q = req.query("q").unwrap_or_default();
        match q.as_str() {
            "results" => Reply::html(
                fixture("ddg/results.html")
                    .replace("{{BASE_ENC}}", "https%3A%2F%2Fdocs.example.com")
                    .replace("{{BASE}}", "https://blog.example.fr"),
            ),
            "none" => Reply::html(fixture("ddg/no_results.html")),
            "challenge" => Reply::html(fixture("ddg/challenge.html")),
            "changed" => Reply::html(fixture("ddg/changed.html")),
            _ => Reply::text(403, "text/html", "Forbidden"),
        }
    })
    .await;
    let mut c = local_config();
    endpoint(&server, ProviderKind::DuckDuckGo, "/html/", &mut c);
    let s = Searcher::new(c.search.clone(), &c.fetch.user_agent).unwrap();

    let out = s.search("results", 10).await;
    assert_eq!(out.provider, Some(ProviderKind::DuckDuckGo));
    let urls: Vec<&str> = out.hits.iter().map(|h| h.url.as_str()).collect();
    assert_eq!(
        urls,
        vec![
            "https://docs.example.com/docs/retry.html",
            "https://blog.example.fr/blog/timeouts.html",
            "https://blog.example.fr/slow.html",
            "https://blog.example.fr/spec.pdf",
        ],
        "ad skipped, uddg decoded, tracking duplicate removed"
    );
    assert_eq!(out.hits[0].source_id, "S1");
    assert_eq!(out.hits[0].title, "Client API — Retry policy");
    assert!(out.hits[0].snippet.contains("idempotent"));
    // The provider's own positions are kept (the ad was 0, duplicate 3).
    assert_eq!(
        out.hits.iter().map(|h| h.rank).collect::<Vec<_>>(),
        vec![1, 2, 4, 5]
    );
    let ua = server.requests()[0]
        .header("user-agent")
        .unwrap()
        .to_string();
    assert!(ua.starts_with("Bricks/"), "{ua}");

    let none = s.search("none", 10).await;
    assert_eq!(none.provider, Some(ProviderKind::DuckDuckGo));
    assert!(none.hits.is_empty());
    assert!(matches!(none.attempts[0].outcome, Ok(0)));

    let ch = s.search("challenge", 10).await;
    assert_eq!(ch.provider, None);
    assert_eq!(ch.failure(), Some(&SearchError::Challenge));

    let changed = s.search("changed", 10).await;
    assert_eq!(changed.failure(), Some(&SearchError::StructureChanged));

    let refused = s.search("blocked", 10).await;
    assert!(matches!(
        refused.failure(),
        Some(SearchError::Http { status: 403, .. })
    ));
}

fn tavily_ok() -> Reply {
    Reply::json(
        200,
        r#"{"query":"q","results":[{"title":"T1","url":"https://t.example/1","content":"from tavily","score":0.9}]}"#,
    )
}

#[tokio::test]
async fn the_cascade_is_visible_bounded_and_never_hides_a_refused_key() {
    let exa_hits = Arc::new(AtomicUsize::new(0));
    let e2 = exa_hits.clone();
    let server = TestServer::start(move |req| {
        let e2 = e2.clone();
        async move {
            match req.path() {
                "/brave" => Reply::json(401, r#"{"error":"invalid token secret-brave"}"#),
                "/tavily" => Reply::json(432, r#"{"detail":"plan limit"}"#),
                "/exa" => {
                    e2.fetch_add(1, Ordering::SeqCst);
                    Reply::json(200, r#"{"results":[{"title":"E","url":"https://e.example/","text":"from exa"}]}"#)
                }
                _ => Reply::new(404),
            }
        }
    })
    .await;
    let mut c = local_config();
    for (k, p) in [
        (ProviderKind::Brave, "/brave"),
        (ProviderKind::Tavily, "/tavily"),
        (ProviderKind::Exa, "/exa"),
    ] {
        endpoint(&server, k, p, &mut c);
    }
    c.search.provider = ProviderKind::Brave;
    c.search.fallback = vec![ProviderKind::Tavily, ProviderKind::Exa];
    let s = Searcher::new(c.search.clone(), &c.fetch.user_agent).unwrap();
    let out = s.search("q", 5).await;
    assert_eq!(out.provider, Some(ProviderKind::Exa));
    assert!(out.used_fallback());
    let outcomes: Vec<_> = out
        .attempts
        .iter()
        .map(|a| (a.provider, a.outcome.clone()))
        .collect();
    assert_eq!(
        outcomes,
        vec![
            (ProviderKind::Brave, Err(SearchError::Auth { status: 401 })),
            (
                ProviderKind::Tavily,
                Err(SearchError::Quota { status: 432 })
            ),
            (ProviderKind::Exa, Ok(1)),
        ]
    );
    // Each key went to its own provider only, in its own header.
    let reqs = server.requests();
    let by = |p: &str| reqs.iter().find(|r| r.path() == p).unwrap();
    assert_eq!(
        by("/brave").header("x-subscription-token"),
        Some("secret-brave")
    );
    assert_eq!(
        by("/tavily").header("authorization"),
        Some("Bearer secret-tavily")
    );
    assert_eq!(by("/exa").header("x-api-key"), Some("secret-exa"));
    assert!(by("/exa").header("authorization").is_none());
    let dump = format!("{out:?} {}", serde_json::to_string(&out).unwrap());
    assert!(
        !dump.contains("secret-"),
        "no key in results or errors: {dump}"
    );

    // Bounded: two attempts allowed, the third provider is never asked.
    let mut c2 = c.clone();
    c2.search.max_attempts = 2;
    let before = exa_hits.load(Ordering::SeqCst);
    let out = Searcher::new(c2.search, &c.fetch.user_agent)
        .unwrap()
        .search("q", 5)
        .await;
    assert_eq!(out.attempts.len(), 2);
    assert_eq!(out.provider, None);
    assert_eq!(exa_hits.load(Ordering::SeqCst), before);

    // A refused key alone: reported, not retried, not replaced silently.
    let mut c3 = c.clone();
    c3.search.fallback.clear();
    let out = Searcher::new(c3.search, &c.fetch.user_agent)
        .unwrap()
        .search("q", 5)
        .await;
    assert_eq!(out.attempts.len(), 1);
    assert_eq!(out.failure(), Some(&SearchError::Auth { status: 401 }));
}

#[tokio::test]
async fn rate_limits_are_honoured_once_and_timeouts_fall_back() {
    let calls = Arc::new(AtomicUsize::new(0));
    let c2 = calls.clone();
    let server = TestServer::start(move |req| {
        let calls = c2.clone();
        async move {
            match req.path() {
                "/tavily" => {
                    if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                        Reply::json(429, "{}").header("retry-after", "0.1")
                    } else {
                        tavily_ok()
                    }
                }
                "/brave" => Reply::json(200, "{}").delay(Duration::from_secs(3)),
                "/html/" => Reply::html(fixture("ddg/no_results.html")),
                _ => Reply::new(404),
            }
        }
    })
    .await;
    let mut c = local_config();
    endpoint(&server, ProviderKind::Tavily, "/tavily", &mut c);
    endpoint(&server, ProviderKind::Brave, "/brave", &mut c);
    endpoint(&server, ProviderKind::DuckDuckGo, "/html/", &mut c);
    c.search.provider = ProviderKind::Tavily;
    let out = Searcher::new(c.search.clone(), "t")
        .unwrap()
        .search("q", 5)
        .await;
    assert_eq!(out.provider, Some(ProviderKind::Tavily));
    assert_eq!(out.attempts.len(), 2);
    assert!(matches!(
        out.attempts[0].outcome,
        Err(SearchError::RateLimited {
            retry_after_ms: Some(100)
        })
    ));
    assert_eq!(out.hits[0].snippet, "from tavily");

    c.search.provider = ProviderKind::Brave;
    c.search.fallback = vec![ProviderKind::DuckDuckGo];
    c.search.timeout = Duration::from_millis(300);
    let out = Searcher::new(c.search, "t").unwrap().search("q", 5).await;
    assert!(matches!(
        out.attempts[0].outcome,
        Err(SearchError::Timeout { .. })
    ));
    assert_eq!(out.provider, Some(ProviderKind::DuckDuckGo));
    assert!(out.used_fallback());
}

// ─── Downloads ───────────────────────────────────────────────────────────────

fn page(i: usize) -> String {
    format!(
        "<html><head><title>P{i}</title></head><body><main><p>Page {i}.</p></main></body></html>"
    )
}

#[tokio::test]
async fn downloads_overlap_within_global_and_per_host_limits() {
    // Two servers (two hosts for the limiter) sharing one in-flight counter.
    let now = Arc::new(AtomicUsize::new(0));
    let max = Arc::new(AtomicUsize::new(0));
    let mk = |now: Arc<AtomicUsize>, max: Arc<AtomicUsize>| {
        move |req: bricks_testkit::Request| {
            let (now, max) = (now.clone(), max.clone());
            async move {
                let n = now.fetch_add(1, Ordering::SeqCst) + 1;
                max.fetch_max(n, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(150)).await;
                now.fetch_sub(1, Ordering::SeqCst);
                Reply::html(page(req.target.len()))
            }
        }
    };
    let a = TestServer::start(mk(now.clone(), max.clone())).await;
    let b = TestServer::start(mk(now.clone(), max.clone())).await;
    let mut c = local_config();
    c.fetch.concurrency = 3;
    c.fetch.per_host = 2;
    let f = Arc::new(Fetcher::new(c.fetch).unwrap());
    let urls: Vec<String> = (0..4)
        .map(|i| a.url(&format!("/a{i}")))
        .chain((0..4).map(|i| b.url(&format!("/b{i}"))))
        .collect();
    let out = f.fetch_many(&urls).await;
    assert!(out.iter().all(|r| r.is_ok()));
    // Results come back in the order asked, whatever finished first.
    for (r, u) in out.iter().zip(&urls) {
        assert_eq!(r.as_ref().unwrap().requested.as_str(), u);
    }
    assert_eq!(a.max_in_flight(), 2, "per-host limit reached, not exceeded");
    assert_eq!(b.max_in_flight(), 2);
    assert_eq!(
        max.load(Ordering::SeqCst),
        3,
        "downloads overlapped up to the global limit"
    );
}

#[tokio::test]
async fn timeouts_redirects_and_failures_are_reported_per_url() {
    let server = TestServer::start(|req| async move {
        match req.path() {
            "/ok" => Reply::html(page(1)),
            "/slow" => Reply::html(page(2)).delay(Duration::from_secs(3)),
            "/slow-body" => Reply::new(200)
                .header("content-type", "text/html")
                .chunk(Duration::ZERO, b"<html><body>".to_vec())
                .chunk(Duration::from_secs(3), b"late</body></html>".to_vec())
                .length(Length::None),
            "/r1" => Reply::redirect(302, "/r2"),
            "/r2" => Reply::redirect(301, "ok"),
            "/loop" => Reply::redirect(302, "/loop"),
            "/to-metadata" => Reply::redirect(302, "http://169.254.169.254/latest/meta-data/"),
            "/missing" => Reply::new(404),
            _ => Reply::new(500),
        }
    })
    .await;
    let f = Arc::new(Fetcher::new(local_config().fetch).unwrap());
    let urls: Vec<String> = [
        "/ok",
        "/slow",
        "/r1",
        "/missing",
        "/loop",
        "/to-metadata",
        "/slow-body",
    ]
    .iter()
    .map(|p| server.url(p))
    .collect();
    let out = f.fetch_many(&urls).await;
    assert!(out[0].is_ok());
    assert!(matches!(out[1], Err(FetchError::Timeout(_))));
    let r = out[2].as_ref().unwrap();
    assert_eq!(r.redirects, 2);
    assert_eq!(r.final_url.path(), "/ok");
    assert_eq!(
        out[3].as_ref().unwrap_err(),
        &FetchError::Http { status: 404 }
    );
    assert_eq!(
        out[4].as_ref().unwrap_err(),
        &FetchError::TooManyRedirects(5)
    );
    assert!(
        matches!(&out[5], Err(FetchError::Policy(PolicyError::Private(h))) if h == "169.254.169.254"),
        "a redirect to a private address is refused: {:?}",
        out[5]
    );
    assert!(
        matches!(out[6], Err(FetchError::Timeout(_))),
        "the timeout covers the body"
    );
}

#[tokio::test]
async fn bodies_are_bounded_after_decompression_whatever_the_headers_say() {
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
    gz.write_all(&vec![b'a'; 5_000_000]).unwrap();
    let bomb = gz.finish().unwrap();
    assert!(bomb.len() < 50_000);
    let bomb = Arc::new(bomb);
    let server = TestServer::start(move |req| {
        let bomb = bomb.clone();
        async move {
            match req.path() {
                "/gzip" => Reply::new(200)
                    .header("content-type", "text/plain")
                    .header("content-encoding", "gzip")
                    .body((*bomb).clone()),
                "/no-length" => {
                    let mut r = Reply::new(200)
                        .header("content-type", "text/plain")
                        .length(Length::None);
                    for _ in 0..10 {
                        r = r.chunk(Duration::from_millis(5), vec![b'x'; 5000]);
                    }
                    r
                }
                "/short-length" => {
                    Reply::text(200, "text/plain", vec![b'y'; 1000]).length(Length::Wrong(10))
                }
                "/long-length" => Reply::text(200, "text/plain", vec![b'z'; 1000])
                    .length(Length::Wrong(1_000_000)),
                _ => Reply::new(404),
            }
        }
    })
    .await;
    let mut c = local_config();
    c.fetch.max_page_bytes = 200_000;
    let f = Fetcher::new(c.fetch).unwrap();
    let p = f.fetch(&server.url("/gzip")).await.unwrap();
    assert_eq!(p.body.len(), 200_000, "cut at the decoded limit");
    assert!(p.truncated);
    // Decoded by the client: the header is gone, the bytes are plain.
    assert_eq!(p.content_encoding, None);
    assert!(p.body.iter().all(|b| *b == b'a'));

    let p = f.fetch(&server.url("/no-length")).await.unwrap();
    assert_eq!(p.body.len(), 50_000);
    assert!(!p.truncated);

    // A length shorter than the body: only what was announced is read.
    let p = f.fetch(&server.url("/short-length")).await.unwrap();
    assert_eq!(p.body.len(), 10);
    // A length longer than the body: what arrived is kept, marked incomplete.
    let p = f.fetch(&server.url("/long-length")).await.unwrap();
    assert_eq!(p.body.len(), 1000);
    assert!(p.truncated && p.interrupted.is_some(), "{p:?}");
}

#[tokio::test]
async fn the_byte_budget_of_a_call_is_shared_and_private_hosts_need_an_exception() {
    let server =
        TestServer::start(|_| async { Reply::text(200, "text/plain", vec![b'q'; 150_000]) }).await;
    let mut c = local_config();
    c.fetch.max_page_bytes = 200_000;
    c.fetch.max_total_bytes = 300_000;
    let f = Arc::new(Fetcher::new(c.fetch.clone()).unwrap());
    let urls: Vec<String> = (0..3).map(|i| server.url(&format!("/{i}"))).collect();
    let out = f.fetch_many(&urls).await;
    let total: usize = out
        .iter()
        .filter_map(|r| r.as_ref().ok())
        .map(|p| p.body.len())
        .sum();
    assert!(total <= 300_000, "{total}");
    assert!(
        out.iter()
            .any(|r| matches!(r, Ok(p) if p.truncated) || matches!(r, Err(FetchError::Budget)))
    );

    let mut public = c.fetch.clone();
    public.allow_private.clear();
    let f = Fetcher::new(public).unwrap();
    assert!(matches!(
        f.fetch(&server.url("/x")).await,
        Err(FetchError::Policy(PolicyError::Private(_)))
    ));
    assert!(matches!(
        f.fetch("http://localhost:1/").await,
        Err(FetchError::Policy(PolicyError::Private(_)))
    ));
}

#[tokio::test]
async fn cancelling_a_call_stops_downloads_not_yet_started() {
    let server = TestServer::start(|_| async {
        tokio::time::sleep(Duration::from_millis(400)).await;
        Reply::html(page(0))
    })
    .await;
    let mut c = local_config();
    c.fetch.per_host = 2;
    let f = Arc::new(Fetcher::new(c.fetch).unwrap());
    let urls: Vec<String> = (0..6).map(|i| server.url(&format!("/{i}"))).collect();
    let r = tokio::time::timeout(Duration::from_millis(150), f.fetch_many(&urls)).await;
    assert!(r.is_err(), "cancelled");
    tokio::time::sleep(Duration::from_millis(900)).await;
    assert_eq!(
        server.total_requests(),
        2,
        "only the two started downloads reached the server"
    );
}

// ─── Extraction ──────────────────────────────────────────────────────────────

fn extract_fixture(name: &str, url: &str, ct: &str) -> Result<extract::Extracted, Unreadable> {
    let body = std::fs::read(format!(
        "{}/tests/fixtures/pages/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap();
    let url = Url::parse(url).unwrap();
    extract::extract(
        &Source {
            url: &url,
            content_type: Some(ct),
            body: &body,
            truncated: false,
            declared_length: None,
        },
        &WebConfig::default().extract,
    )
}

#[test]
fn documentation_keeps_tables_code_warnings_and_resolved_links() {
    let e = extract_fixture(
        "retry.html",
        "https://docs.example.com/docs/retry.html",
        "text/html",
    )
    .unwrap();
    let md = &e.markdown;
    assert_eq!(e.kind, DocKind::Html);
    assert!(md.starts_with("# "), "{md}");
    assert!(
        md.contains("| `max_retries` | 3 | v2.1 |"),
        "table kept: {md}"
    );
    assert!(
        md.contains("```") && md.contains(".max_retries(5)"),
        "code kept: {md}"
    );
    assert!(
        md.contains("do not retry `POST /payments`"),
        "warning kept: {md}"
    );
    assert!(
        md.contains("(https://docs.example.com/docs/timeouts.html)"),
        "relative link resolved: {md}"
    );
    assert!(
        md.contains("(https://docs.example.com/errors.html#transient)"),
        "{md}"
    );
    for noise in [
        "Pricing",
        "Privacy",
        "window.analytics",
        "font-family",
        "Install",
    ] {
        assert!(!md.contains(noise), "{noise} left in: {md}");
    }
    println!("retry.html strategy: {:?} notes: {:?}", e.strategy, e.notes);
}

#[test]
fn articles_and_navigation_heavy_pages_keep_their_substance() {
    let e = extract_fixture(
        "timeouts_fr.html",
        "https://blog.example.fr/blog/timeouts.html",
        "text/html; charset=utf-8",
    )
    .unwrap();
    assert!(
        e.markdown.contains("30 secondes depuis la version 2.1"),
        "{}",
        e.markdown
    );
    assert!(e.markdown.contains("délai total"));
    assert!(!e.markdown.contains("Accueil"));
    assert!(
        e.title.starts_with("Comprendre les délais d'expiration"),
        "{}",
        e.title
    );

    let e = extract_fixture(
        "nav_heavy.html",
        "https://api.example.com/docs/status",
        "text/html",
    )
    .unwrap();
    assert!(e.markdown.contains("Retry-After"), "{}", e.markdown);
    assert!(
        !e.markdown.contains("Investors") && !e.markdown.contains("Accessibility"),
        "{}",
        e.markdown
    );
}

#[test]
fn unicode_json_shells_and_empty_pages() {
    let e = extract_fixture("unicode.html", "https://x.example/g", "text/html").unwrap();
    for s in ["タイムアウト", "таймаут", "مهلة", "« »", "⏱️", "’"] {
        assert!(e.markdown.contains(s), "{s} lost: {}", e.markdown);
    }
    let j = extract_fixture(
        "data.json",
        "https://x.example/data.json",
        "application/json",
    )
    .unwrap();
    assert_eq!(j.kind, DocKind::Json);
    assert_eq!(j.strategy, Strategy::AsServed);
    assert!(j.markdown.contains("\"max_retries\":3"));
    assert!(matches!(
        extract_fixture("shell.html", "https://x.example/app", "text/html"),
        Err(Unreadable::NeedsJavascript { .. })
    ));
    assert!(matches!(
        extract_fixture("empty.html", "https://x.example/e", "text/html"),
        Err(Unreadable::Empty)
    ));
}

// ─── Ranking on the corpus ──────────────────────────────────────────────────

fn corpus() -> Vec<(String, Vec<chunk::Passage>)> {
    let p = WebConfig::default().passages;
    [
        ("retry.html", "https://docs.example.com/docs/retry.html"),
        (
            "timeouts_fr.html",
            "https://blog.example.fr/blog/timeouts.html",
        ),
        ("nav_heavy.html", "https://api.example.com/docs/status"),
    ]
    .iter()
    .map(|(f, u)| {
        let e = extract_fixture(f, u, "text/html").unwrap();
        let ps = chunk::split(&e.markdown, p.min_chars, p.max_chars);
        (e.markdown, ps)
    })
    .collect()
}

#[test]
fn expected_passages_are_found_in_french_english_and_for_api_names() {
    let docs = corpus();
    let pages: Vec<Vec<chunk::Passage>> = docs.iter().map(|(_, p)| p.clone()).collect();
    let cfg = WebConfig::default().passages;
    for (query, source, needle) in [
        ("max_retries default value", 0, "max_retries"),
        ("délai total par défaut", 1, "30 secondes"),
        ("Retry-After header 429", 2, "Retry-After"),
        ("POST /payments idempotent retry", 0, "POST /payments"),
    ] {
        let sel = rank::select(query, &pages, &cfg);
        assert_eq!(sel.relevance, Relevance::Found, "{query}");
        let first = sel.picked.iter().find(|p| p.context_for.is_none()).unwrap();
        assert_eq!(first.scored.source, source, "{query}: {sel:?}");
        let passage = &pages[source][first.scored.passage];
        assert!(passage.text.contains(needle), "{query}: {}", passage.text);
        // The reference points at the same text in the extracted document.
        let md = &docs[source].0;
        let start = bricks_web::char_to_byte(md, passage.char_start);
        let end = bricks_web::char_to_byte(md, passage.char_end);
        assert_eq!(&md[start..end], passage.text);
    }
    let none = rank::select("kubernetes ingress annotations", &pages, &cfg);
    assert_eq!(none.relevance, Relevance::None);
}

// ─── Whole pipeline ─────────────────────────────────────────────────────────

async fn site() -> TestServer {
    TestServer::start(|req| async move {
        let base = format!("http://{}", req.header("host").unwrap_or_default());
        match req.path() {
            "/html/" => Reply::html(
                fixture("ddg/results.html")
                    .replace(
                        "{{BASE_ENC}}",
                        &base.replace(':', "%3A").replace('/', "%2F"),
                    )
                    .replace("{{BASE}}", &base),
            ),
            "/docs/retry.html" => Reply::html(fixture("pages/retry.html")),
            "/blog/timeouts.html" => Reply::html(fixture("pages/timeouts_fr.html")),
            "/slow.html" => Reply::html(page(9)).delay(Duration::from_secs(3)),
            "/spec.pdf" => Reply::text(200, "application/pdf", b"%PDF-1.7\n%binary".to_vec()),
            _ => Reply::new(404),
        }
    })
    .await
}

#[tokio::test]
async fn research_reads_pages_selects_traceable_passages_and_survives_a_restore() {
    let server = site().await;
    let dir = tempfile::tempdir().unwrap();
    let mut c = local_config();
    endpoint(&server, ProviderKind::DuckDuckGo, "/html/", &mut c);
    let store = Arc::new(WebStore::open(
        dir.path().join("web"),
        c.store.max_session_bytes,
    ));
    let ctx = WebContext::new(c.clone(), Some(store)).unwrap();
    let r = ctx
        .research(
            "max_retries retry policy",
            ResearchOptions {
                results: 8,
                read_pages: 4,
            },
        )
        .await;
    assert_eq!(r.search.provider, Some(ProviderKind::DuckDuckGo));
    assert_eq!(r.pages.len(), 4);
    assert!(r.pages[0].outcome.is_ok() && r.pages[1].outcome.is_ok());
    assert!(matches!(
        &r.pages[2].outcome,
        Err(PageError::Fetch(FetchError::Timeout(_)))
    ));
    assert!(matches!(
        &r.pages[3].outcome,
        Err(PageError::Unreadable(Unreadable::Binary { mime, .. })) if mime == "application/pdf"
    ));
    let sel = r.selection.as_ref().unwrap();
    assert_eq!(sel.relevance, Relevance::Found);
    let first = sel.picked.iter().find(|p| p.context_for.is_none()).unwrap();
    let doc = r.pages[first.scored.source].outcome.as_ref().unwrap();
    let passage = &doc.passages[first.scored.passage];
    assert!(passage.text.contains("max_retries"));
    assert_eq!(r.pages[first.scored.source].source_id, "S1");
    assert!(!passage.section.is_empty());
    // Timings are measured per stage.
    assert!(
        r.timings.fetch_ms >= 700,
        "the slow page held the fetch stage: {:?}",
        r.timings
    );

    // Both readable pages are stored; the raw file is what was received.
    let entry = &doc.entry;
    assert_eq!(entry.id, "D1");
    let saved_raw = std::fs::read(dir.path().join("web").join(&entry.raw_file)).unwrap();
    assert_eq!(saved_raw, fixture("pages/retry.html").into_bytes());
    assert!(!entry.truncated);

    // A restored session reads the document back without downloading it.
    let downloads = server
        .requests()
        .iter()
        .filter(|q| q.path() == "/docs/retry.html")
        .count();
    let restored = WebContext::new(
        c,
        Some(Arc::new(WebStore::open(dir.path().join("web"), 64 << 20))),
    )
    .unwrap();
    let again = restored
        .read(&server.url("/docs/retry.html"), false)
        .await
        .unwrap();
    assert!(again.cached);
    assert_eq!(again.markdown, doc.markdown);
    assert_eq!(
        server
            .requests()
            .iter()
            .filter(|q| q.path() == "/docs/retry.html")
            .count(),
        downloads
    );
    assert!(restored.stored("D2").is_some());
}

#[tokio::test]
async fn ddg_rate_limit_retries_challenge_cooldown_falls_back_and_cache_dedups() {
    let ddg_calls = Arc::new(AtomicUsize::new(0));
    let searx_calls = Arc::new(AtomicUsize::new(0));
    let lite_calls = Arc::new(AtomicUsize::new(0));
    let ddg_c = ddg_calls.clone();
    let searx_c = searx_calls.clone();
    let lite_c = lite_calls.clone();

    let server = TestServer::start(move |req| {
        let ddg_c = ddg_c.clone();
        let searx_c = searx_c.clone();
        let lite_c = lite_c.clone();
        async move {
            let q = req.query("q").unwrap_or_default();
            match req.path() {
                "/html/" => {
                    let n = ddg_c.fetch_add(1, Ordering::SeqCst);
                    if q == "rate" && n == 0 {
                        Reply::text(429, "text/html", "Too Many Requests")
                            .header("retry-after", "0")
                    } else if q == "rate" {
                        Reply::html(
                            fixture("ddg/results.html")
                                .replace("{{BASE_ENC}}", "https%3A%2F%2Fdocs.example.com")
                                .replace("{{BASE}}", "https://blog.example.fr"),
                        )
                    } else {
                        Reply::html(fixture("ddg/challenge.html"))
                    }
                }
                "/searx" => {
                    searx_c.fetch_add(1, Ordering::SeqCst);
                    if q == "challenge_once" {
                        Reply::text(503, "text/plain", "temporarily unavailable")
                    } else {
                        Reply::json(
                            200,
                            r#"{"results":[{"title":"SearX Hit","url":"https://docs.example.com/searx","content":"Clean JSON result"}]}"#,
                        )
                    }
                }
                "/lite/" => {
                    lite_c.fetch_add(1, Ordering::SeqCst);
                    Reply::html(
                        r#"<html><body><table>
                        <tr><td><a class="result-link" href="https://lite.example.org/guide">Lite Guide</a></td></tr>
                        <tr><td class="result-snippet">Fallback snippet from DDG Lite.</td></tr>
                        </table></body></html>"#,
                    )
                }
                _ => Reply::new(404),
            }
        }
    })
    .await;

    let mut c = local_config();
    c.search.fallback = vec![ProviderKind::Searxng, ProviderKind::DdgLite];
    c.search.max_attempts = 5;
    c.search.cache_ttl = Duration::from_secs(30);
    c.search.challenge_cooldown = Duration::from_secs(60);
    endpoint(&server, ProviderKind::DuckDuckGo, "/html/", &mut c);
    endpoint(&server, ProviderKind::Searxng, "/searx", &mut c);
    endpoint(&server, ProviderKind::DdgLite, "/lite/", &mut c);

    let s = Searcher::new(c.search.clone(), &c.fetch.user_agent).unwrap();

    // 1) DDG 429 maps to RateLimited and retries DDG once immediately.
    let rate = s.search("rate", 5).await;
    assert_eq!(rate.provider, Some(ProviderKind::DuckDuckGo));
    assert!(matches!(
        rate.attempts[0].outcome,
        Err(SearchError::RateLimited { .. })
    ));
    assert_eq!(ddg_calls.load(Ordering::SeqCst), 2);

    // 2) Identical cached query does not hit DDG again.
    let cached = s.search("rate", 5).await;
    assert_eq!(cached.hits.len(), rate.hits.len());
    assert_eq!(ddg_calls.load(Ordering::SeqCst), 2);

    // 3) Challenge puts DuckDuckGo into cooldown and cascades through Searxng (503) to DdgLite.
    let chal = s.search("challenge_once", 5).await;
    assert_eq!(chal.provider, Some(ProviderKind::DdgLite));
    assert_eq!(chal.hits[0].url, "https://lite.example.org/guide");
    assert_eq!(ddg_calls.load(Ordering::SeqCst), 3);

    // 4) Subsequent query skips DuckDuckGo without sending a network request to it.
    let next = s.search("after_cooldown", 5).await;
    assert_eq!(next.provider, Some(ProviderKind::Searxng));
    assert_eq!(next.hits[0].url, "https://docs.example.com/searx");
    assert_eq!(
        ddg_calls.load(Ordering::SeqCst),
        3,
        "cooldown must skip DDG over the wire when fallbacks exist"
    );
    assert!(matches!(
        next.attempts[0].outcome,
        Err(SearchError::Unavailable(_))
    ));
}

#[tokio::test]
async fn research_fills_up_when_early_hits_fail_and_drops_binary_early() {
    let server = TestServer::start(|req| async move {
        let base = format!("http://{}", req.header("host").unwrap_or_default());
        let searx_json = format!(
            r#"{{"results":[
                {{"title":"Blocked","url":"{base}/blocked","content":"403 page"}},
                {{"title":"Binary","url":"{base}/spec.pdf","content":"pdf"}},
                {{"title":"Good One","url":"{base}/good1.html","content":"first readable"}},
                {{"title":"Good Two","url":"{base}/good2.html","content":"second readable"}}
            ]}}"#
        );
        match req.path() {
            "/searx" => Reply::json(200, &searx_json),
            "/blocked" => Reply::text(403, "text/html", "Forbidden"),
            "/spec.pdf" => Reply::text(200, "application/pdf", b"%PDF-1.7\n%binary".to_vec()),
            "/good1.html" => Reply::html(fixture("pages/retry.html")),
            "/good2.html" => Reply::html(fixture("pages/timeouts_fr.html")),
            _ => Reply::new(404),
        }
    })
    .await;

    let mut c = local_config();
    c.search.provider = ProviderKind::Searxng;
    endpoint(&server, ProviderKind::Searxng, "/searx", &mut c);
    let ctx = WebContext::new(c, None).unwrap();

    let r = ctx
        .research(
            "retry policy timeouts",
            ResearchOptions {
                results: 6,
                read_pages: 2,
            },
        )
        .await;

    let ok_ids: Vec<&str> = r
        .pages
        .iter()
        .filter(|p| p.outcome.is_ok())
        .map(|p| p.source_id.as_str())
        .collect();
    assert_eq!(ok_ids, vec!["S3", "S4"]);
    assert!(matches!(
        r.pages[0].outcome,
        Err(PageError::Fetch(FetchError::Http { status: 403, .. }))
    ));
    assert!(matches!(
        r.pages[1].outcome,
        Err(PageError::Unreadable(Unreadable::Binary { bytes: 0, .. }))
    ));
}

#[tokio::test]
async fn exa_text_rescues_403_and_alternate_markdown_or_jsonld_rescues_js_shell() {
    let server = TestServer::start(|req| async move {
        let base = format!("http://{}", req.header("host").unwrap_or_default());
        match req.path() {
            "/exa" => Reply::json(
                200,
                &format!(
                    r##"{{"results":[
                    {{"title":"WAF Protected","url":"{base}/waf.html","text":"# WAF Article\n\nRecovered retry policy body from the text given by Exa with detailed idempotency rules, exponential backoff intervals, jitter configuration, and upstream 503 handling.\n\nEnsure max_retries stays bounded across non-idempotent requests. Every attempt is logged with its delay, its status and the idempotency key, so that a duplicate can be traced later. A request that already reached the server is never sent twice without that key."}},
                    {{"title":"Alt Markdown","url":"{base}/spa-alt.html","text":"alt md"}},
                    {{"title":"JSON-LD SPA","url":"{base}/spa-jsonld.html","text":"jsonld"}}
                ]}}"##
                ),
            ),
            "/waf.html" => Reply::text(403, "text/html", "Blocked by WAF"),
            "/spa-alt.html" => Reply::html(format!(
                r#"<!doctype html><html><head>
                    <title>Docs</title>
                    <link rel="alternate" type="text/markdown" href="{base}/spa-alt.md">
                </head><body><div id="root"></div><script src="/app.js"></script></body></html>"#
            )),
            "/spa-alt.md" => Reply::text(
                200,
                "text/markdown; charset=utf-8",
                "# Alternate Markdown Docs\n\nFull documentation served cleanly without executing JavaScript.",
            ),
            "/spa-jsonld.html" => Reply::html(
                r#"<!doctype html><html><head>
                    <title>JSON-LD Post</title>
                    <meta name="description" content="Fallback summary for retry delays.">
                    <script type="application/ld+json">{"@type":"Article","headline":"Retry Architecture","articleBody":"Use bounded exponential backoff with jitter when upstream services return transient 503 responses. Never retry non-idempotent mutations without an explicit idempotency key and respect Retry-After headers when rate limited."}</script>
                </head><body><div id="app"></div><script src="/bundle.js"></script></body></html>"#,
            ),
            _ => Reply::new(404),
        }
    })
    .await;

    let mut c = local_config();
    c.search.provider = ProviderKind::Exa;
    endpoint(&server, ProviderKind::Exa, "/exa", &mut c);
    let ctx = WebContext::new(c, None).unwrap();

    let r = ctx
        .research(
            "retry policy idempotency",
            ResearchOptions {
                results: 5,
                read_pages: 3,
            },
        )
        .await;

    assert_eq!(r.pages.len(), 3);
    let p0 = r.pages[0].outcome.as_ref().expect("exa text rescue");
    assert!(p0.markdown.contains("WAF Article"));
    assert_eq!(p0.entry.final_url, server.url("/waf.html"));

    let p1 = r.pages[1]
        .outcome
        .as_ref()
        .expect("alternate markdown rescue");
    assert!(p1.markdown.contains("Alternate Markdown Docs"));
    assert_eq!(p1.entry.final_url, server.url("/spa-alt.md"));

    let p2 = r.pages[2].outcome.as_ref().expect("json-ld rescue");
    assert!(p2.markdown.contains("exponential backoff"));
    assert!(p2.markdown.contains("Fallback summary"));
}

/// Three results: a readable page, a site that refuses downloads, a PDF.
async fn tavily_site() -> TestServer {
    TestServer::start(|req| async move {
        let base = format!("http://{}", req.header("host").unwrap_or_default());
        let text = "The whole text given by the provider for this page. ".repeat(8);
        match req.path() {
            "/tavily" => Reply::json(
                200,
                &serde_json::json!({"results": [
                    {"title": "Open", "url": format!("{base}/docs/retry.html"), "score": 0.9,
                     "content": "# Retry\n\nCall `set.join\\_next()` on a Vec<T>.\n\n    max_retries = 3 [...] Second chunk about delays.",
                     "raw_content": text},
                    {"title": "Refused", "url": format!("{base}/refused"), "score": 0.8,
                     "content": "Jitter spreads the attempts.", "raw_content": text},
                    {"title": "Spec", "url": format!("{base}/spec.pdf"), "score": 0.7,
                     "content": "The PDF says 503.", "raw_content": text},
                    {"title": "Gone", "url": format!("{base}/gone"), "score": 0.6,
                     "content": "An old page.", "raw_content": text}
                ]})
                .to_string(),
            ),
            "/docs/retry.html" => Reply::html(fixture("pages/retry.html")),
            "/refused" => Reply::text(403, "text/html", "Forbidden"),
            "/spec.pdf" => Reply::text(200, "application/pdf", b"%PDF-1.7\n%binary".to_vec()),
            _ => Reply::new(404),
        }
    })
    .await
}

#[tokio::test]
async fn tavily_excerpts_are_kept_whole_and_no_page_is_downloaded() {
    let server = tavily_site().await;
    let mut c = local_config();
    c.search.provider = ProviderKind::Tavily;
    endpoint(&server, ProviderKind::Tavily, "/tavily", &mut c);
    let ctx = WebContext::new(c, None).unwrap();
    let options = |read_pages| ResearchOptions {
        results: 8,
        read_pages,
    };

    let r = ctx.research("combien de tentatives", options(5)).await;
    assert_eq!(server.total_requests(), 1, "only the search itself");
    assert!(r.pages.is_empty() && r.selection.is_none());
    assert_eq!(r.excerpts.len(), 4);
    assert_eq!(r.excerpts[0].source_id, "S1");
    assert_eq!(
        r.excerpts[0].text,
        "# Retry\nCall `set.join_next()` on a Vec<T>.\n    max_retries = 3\n[…]\nSecond chunk about delays."
    );

    // Results only: no excerpt, still no download.
    let short = ctx.research("combien de tentatives", options(0)).await;
    assert!(short.excerpts.is_empty() && short.pages.is_empty());
    assert_eq!(short.search.hits.len(), 4);
    assert_eq!(
        server.total_requests(),
        1,
        "same query, answered by the cache"
    );
}

#[tokio::test]
async fn provider_text_never_hides_a_page_read_from_the_site() {
    // The page answers 503 while `down` is not zero.
    let down = Arc::new(AtomicUsize::new(1));
    let d2 = down.clone();
    let server = TestServer::start(move |req| {
        let down = d2.clone();
        async move {
            let base = format!("http://{}", req.header("host").unwrap_or_default());
            let text = "Text given by the provider. ".repeat(12);
            match req.path() {
                "/tavily" => Reply::json(
                    200,
                    &serde_json::json!({"results": [
                        {"title": "P", "url": format!("{base}/p"), "content": "x", "raw_content": text},
                        {"title": "R", "url": format!("{base}/app#/api"), "content": "x", "raw_content": text}
                    ]})
                    .to_string(),
                ),
                "/p" if down.load(Ordering::SeqCst) == 0 => {
                    Reply::html(fixture("pages/retry.html"))
                }
                _ => Reply::new(503),
            }
        }
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let mut c = local_config();
    c.search.provider = ProviderKind::Tavily;
    endpoint(&server, ProviderKind::Tavily, "/tavily", &mut c);
    let store = Arc::new(WebStore::open(dir.path().join("web"), 64 << 20));
    let ctx = WebContext::new(c, Some(store.clone())).unwrap();
    ctx.research(
        "q",
        ResearchOptions {
            results: 5,
            read_pages: 5,
        },
    )
    .await;
    let url = server.url("/p");

    // Down: the provider's text stands in, stored once.
    let first = ctx.read(&url, false).await.unwrap();
    let second = ctx.read(&url, false).await.unwrap();
    assert!(first.entry.is_provider_content());
    assert_eq!(first.entry.id, second.entry.id);
    assert_eq!(store.list().len(), 1);

    // Back up: the site is asked again without `refresh`.
    down.store(0, Ordering::SeqCst);
    let real = ctx.read(&url, false).await.unwrap();
    assert!(!real.entry.is_provider_content());

    // A refresh that fails says so and keeps the page read from the site.
    down.store(1, Ordering::SeqCst);
    assert!(ctx.read(&url, true).await.is_err());
    assert_eq!(ctx.read(&url, false).await.unwrap().entry.id, real.entry.id);

    // Another route of the same address is another page.
    assert!(ctx.read(&server.url("/app#/api"), false).await.is_ok());
    assert!(
        ctx.read(&server.url("/app#/install"), false).await.is_err(),
        "the text of /api must not answer for /install"
    );
}

#[tokio::test]
async fn a_page_the_site_refuses_is_read_from_the_provider_text() {
    let server = tavily_site().await;
    let dir = tempfile::tempdir().unwrap();
    let mut c = local_config();
    c.search.provider = ProviderKind::Tavily;
    endpoint(&server, ProviderKind::Tavily, "/tavily", &mut c);
    let store = Arc::new(WebStore::open(dir.path().join("web"), 64 << 20));
    let ctx = WebContext::new(c, Some(store)).unwrap();

    // Nothing to fall back on before the search.
    assert!(matches!(
        ctx.read(&server.url("/refused"), false).await,
        Err(PageError::Fetch(FetchError::Http { status: 403 }))
    ));
    ctx.research(
        "retry",
        ResearchOptions {
            results: 8,
            read_pages: 5,
        },
    )
    .await;

    // A page that can be read is the real one, not the provider's text.
    let open = ctx
        .read(&server.url("/docs/retry.html"), false)
        .await
        .unwrap();
    assert!(!open.entry.is_provider_content());
    assert!(open.markdown.contains("max_retries"));

    for path in ["/refused", "/spec.pdf"] {
        let doc = ctx.read(&server.url(path), false).await.unwrap();
        assert!(doc.entry.is_provider_content(), "{path}");
        assert!(doc.markdown.contains("whole text given by the provider"));
        assert!(doc.entry.notes[0].contains("after direct fetch failed"));
    }

    // A page that no longer exists is not brought back.
    assert!(matches!(
        ctx.read(&server.url("/gone"), false).await,
        Err(PageError::Fetch(FetchError::Http { status: 404 }))
    ));
}

#[tokio::test]
async fn store_search_ttl_expires_stale_results_while_direct_read_stays_cached() {
    let body = fixture("pages/retry.html");
    let server = TestServer::start(move |req| {
        let body = body.clone();
        async move {
            let base = format!("http://{}", req.header("host").unwrap_or_default());
            match req.path() {
                "/searx" => Reply::json(
                    200,
                    &format!(
                        r#"{{"results":[{{"title":"Retry","url":"{base}/docs/retry.html","content":"retry"}} ]}}"#
                    ),
                ),
                "/docs/retry.html" => Reply::html(body.clone()),
                _ => Reply::new(404),
            }
        }
    })
    .await;

    let dir = tempfile::tempdir().unwrap();
    let mut c = local_config();
    c.search.provider = ProviderKind::Searxng;
    c.search.cache_ttl = Duration::ZERO;
    c.store.search_ttl_secs = 60;
    endpoint(&server, ProviderKind::Searxng, "/searx", &mut c);

    let store_path = dir.path().join("web");
    let ctx = WebContext::new(
        c.clone(),
        Some(Arc::new(WebStore::open(
            &store_path,
            c.store.max_session_bytes,
        ))),
    )
    .unwrap();
    let r1 = ctx
        .research(
            "retry",
            ResearchOptions {
                results: 2,
                read_pages: 1,
            },
        )
        .await;
    assert!(!r1.pages[0].outcome.as_ref().unwrap().cached);
    drop(ctx);

    // Backdate `fetched_at` in index.json past `search_ttl_secs = 60`.
    let idx_path = store_path.join("index.json");
    let raw = std::fs::read_to_string(&idx_path).unwrap();
    let needle = format!(
        "\"fetched_at\": {}",
        WebStore::open(&store_path, c.store.max_session_bytes)
            .get("D1")
            .unwrap()
            .fetched_at
    );
    let stale = raw.replace(&needle, "\"fetched_at\": 1");
    assert_ne!(stale, raw, "fetched_at must be backdated in index.json");
    std::fs::write(&idx_path, stale).unwrap();

    // Direct WebFetch (`read`) ignores search TTL and serves the stored snapshot.
    let restored =
        WebContext::new(c, Some(Arc::new(WebStore::open(&store_path, 64 << 20)))).unwrap();
    let doc = restored
        .read(&server.url("/docs/retry.html"), false)
        .await
        .unwrap();
    assert!(doc.cached);
    let fetches_before = server
        .requests()
        .iter()
        .filter(|q| q.path() == "/docs/retry.html")
        .count();
    assert_eq!(fetches_before, 1);

    // WebSearch (`research`) treats the stale entry as expired and refreshes it.
    let r2 = restored
        .research(
            "retry",
            ResearchOptions {
                results: 2,
                read_pages: 1,
            },
        )
        .await;
    assert!(!r2.pages[0].outcome.as_ref().unwrap().cached);
    let fetches_after = server
        .requests()
        .iter()
        .filter(|q| q.path() == "/docs/retry.html")
        .count();
    assert_eq!(fetches_after, 2);
}

#[tokio::test]
async fn redirect_enforces_per_host_concurrency_on_target_host() {
    let active_target = Arc::new(AtomicUsize::new(0));
    let max_active_target = Arc::new(AtomicUsize::new(0));
    let a = active_target.clone();
    let m = max_active_target.clone();

    let target = TestServer::start(move |req| {
        let a = a.clone();
        let m = m.clone();
        async move {
            let cur = a.fetch_add(1, Ordering::SeqCst) + 1;
            m.fetch_max(cur, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(80)).await;
            a.fetch_sub(1, Ordering::SeqCst);
            Reply::html(format!("<html><body><p>{}</p></body></html>", req.path()))
        }
    })
    .await;

    let target_base = target.url("");
    let redirector = TestServer::start(move |req| {
        let tb = target_base.clone();
        async move {
            let dest = format!("{tb}{}", req.path());
            Reply::new(302).header("location", &dest)
        }
    })
    .await;

    let mut c = local_config();
    c.fetch.per_host = 1;
    c.fetch.concurrency = 4;
    c.fetch.page_timeout = Duration::from_secs(2);
    c.fetch.budget = Duration::from_secs(3);
    let fetcher = Arc::new(Fetcher::new(c.fetch).unwrap());

    let urls = vec![
        redirector.url("/a"),
        redirector.url("/b"),
        redirector.url("/c"),
    ];
    let results = fetcher.fetch_many(&urls).await;
    assert!(results.iter().all(|r| r.is_ok()), "{results:?}");
    assert_eq!(max_active_target.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn search_retries_once_on_transient_network_drop() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        // First connection: drop immediately to simulate TCP reset / early EOF.
        let (stream1, _) = listener.accept().await.unwrap();
        drop(stream1);
        // Second connection (automatic retry): return valid SearXNG JSON.
        let (mut stream2, _) = listener.accept().await.unwrap();
        let mut buf = [0u8; 2048];
        let _ = stream2.read(&mut buf).await;
        let body = r#"{"results":[{"title":"Recovered Hit","url":"https://docs.example.com/ok","content":"Retried cleanly"}]}"#;
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = stream2.write_all(resp.as_bytes()).await;
    });

    let mut c = local_config();
    c.search.provider = ProviderKind::Searxng;
    c.search.max_retry_wait = Duration::from_millis(500);
    let p = c
        .search
        .providers
        .iter_mut()
        .find(|p| p.kind == ProviderKind::Searxng)
        .unwrap();
    p.endpoint = Url::parse(&format!("http://{addr}/search")).unwrap();

    let s = Searcher::new(c.search, &c.fetch.user_agent).unwrap();
    let out = s.search("retry", 5).await;
    let _ = handle.await;

    assert_eq!(out.provider, Some(ProviderKind::Searxng));
    assert_eq!(out.attempts.len(), 2);
    assert!(matches!(
        out.attempts[0].outcome,
        Err(SearchError::Network(_))
    ));
    assert_eq!(out.hits[0].title, "Recovered Hit");
}

#[tokio::test]
async fn pdf_extractor_reads_valid_pdf_reports_failures_and_never_truncates() {
    struct FakePdf;
    impl extract::PdfExtractor for FakePdf {
        fn extract_pdf(&self, body: &[u8]) -> Result<extract::PdfText, String> {
            if body.windows(5).any(|w| w == b"VALID") {
                Ok(extract::PdfText {
                    title: "Spec".into(),
                    markdown: "# Spec\n\nPDF body content.".into(),
                    notes: vec!["PDF: 1 page(s)".into()],
                })
            } else {
                Err("invalid xref table".into())
            }
        }
    }

    let server = TestServer::start(|req| async move {
        match req.path() {
            "/ok.pdf" => Reply::text(200, "application/pdf", b"%PDF-1.4\nVALID\n%%EOF".to_vec()),
            "/bad.pdf" => Reply::text(200, "application/pdf", b"%PDF-1.4\ncorrupt".to_vec()),
            "/huge.pdf" => Reply::text(200, "application/pdf", vec![b'x'; 5_000]),
            "/huge-nolength.pdf" => {
                Reply::text(200, "application/pdf", vec![b'y'; 5_000]).length(Length::None)
            }
            _ => Reply::new(404),
        }
    })
    .await;

    let mut c = local_config();
    c.fetch.max_pdf_bytes = 2_000;
    let ctx = WebContext::new(c, None)
        .unwrap()
        .with_pdf_extractor(Arc::new(FakePdf));

    let ok = ctx.read(&server.url("/ok.pdf"), true).await.unwrap();
    assert_eq!(ok.entry.strategy, "PDF text extraction");
    assert!(ok.markdown.contains("PDF body content"));

    let bad = ctx.read(&server.url("/bad.pdf"), true).await.unwrap_err();
    assert!(
        matches!(bad, PageError::Unreadable(Unreadable::PdfFailed { .. })),
        "{bad:?}"
    );

    let huge = ctx.read(&server.url("/huge.pdf"), true).await.unwrap_err();
    assert!(
        matches!(huge, PageError::Unreadable(Unreadable::Binary { .. })),
        "{huge:?}"
    );

    let huge_stream = ctx
        .read(&server.url("/huge-nolength.pdf"), true)
        .await
        .unwrap_err();
    assert!(
        matches!(
            huge_stream,
            PageError::Unreadable(Unreadable::Binary { .. })
        ),
        "{huge_stream:?}"
    );
}
