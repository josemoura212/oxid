//! Custom domains end to end: connect, prove, name a link, follow it.
//!
//! Postgres comes from `#[sqlx::test]` and API tokens are the credential, so only
//! the tests about a warm cache need Redis. Redis outlives each test database,
//! which is why those use a host no other run has.
#![allow(clippy::unwrap_used)]

use std::{
    num::NonZeroUsize,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use axum::{
    Router,
    body::Body,
    http::{Method, Request, StatusCode, header},
    response::Response,
};
use http_body_util::BodyExt;
use oxid::{
    analytics::{ClickSink, ClickTx},
    auth::{
        onetime::OneTimeTokens,
        password::{Decoy, Hasher},
        session::SessionStore,
        token,
    },
    cache::{self, Cache},
    codec,
    configuration::{CacheSettings, RateLimitSettings},
    dns::Dns,
    email::Mailer,
    repo, routes,
    state::AppState,
};
use oxid_shared::{DomainSummary, LinkPage, OwnedLink, ShortenResponse};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;

const BASE_URL: &str = "https://oxid.test";
const MAIN_HOST: &str = "oxid.test";
const HOST: &str = "go.example.com";
const DEFAULT_REDIS: &str = "redis://127.0.0.1:6381";
const URL: &str = "https://example.com/first";
const OTHER_URL: &str = "https://example.com/second";

/// `records` is what every TXT lookup answers.
fn app(pool: PgPool, cache: Cache, records: Vec<String>) -> Router {
    let state = Arc::new(AppState {
        db_pool: pool,
        cache,
        sessions: SessionStore::disabled(),
        tokens: OneTimeTokens::disabled(),
        mailer: Mailer::disabled(),
        site_url: BASE_URL.to_owned(),
        dns: Dns::Fixed(records),
        require_confirmation: true,
        base_url: BASE_URL.to_owned(),
        proxy_hops: NonZeroUsize::MIN,
        clicks: ClickSink::disabled(),
        clicks_tx: ClickTx::disabled(),
        hasher: Hasher::new(1, Duration::from_secs(5), Decoy::generate().unwrap()),
        secure_cookies: true,
        session_ttl_seconds: 3600,
    });

    routes::router(
        state,
        RateLimitSettings {
            shorten_per_second: 1_000,
            shorten_burst: 10_000,
            login_per_second: 1_000,
            login_burst: 10_000,
            email_per_second: 1_000,
            email_burst: 10_000,
            hash_concurrency: 1,
            hash_wait_ms: 5_000,
        },
    )
    .unwrap()
}

fn plain_app(pool: &PgPool) -> Router {
    app(pool.clone(), Cache::disabled(), Vec::new())
}

async fn cached_app(pool: &PgPool) -> Router {
    let url = std::env::var("OXID_TEST_REDIS").unwrap_or_else(|_| DEFAULT_REDIS.to_owned());
    let url = url.strip_prefix("redis://").unwrap_or(&url);
    let (host, port) = url.rsplit_once(':').unwrap();
    let settings = CacheSettings {
        host: host.to_owned(),
        port: port.parse().unwrap(),
        negative_ttl_seconds: 60,
        connect_timeout_seconds: 2,
    };
    let conn = cache::connect(&settings).await.unwrap();

    app(
        pool.clone(),
        Cache::new(conn, settings.negative_ttl_seconds),
        Vec::new(),
    )
}

fn fresh_host() -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    format!("t{}.example.com", now.as_nanos())
}

/// An account, as the API token that speaks for it.
async fn account(pool: &PgPool, email: &str) -> String {
    let user = repo::create_user(pool, email, "not-a-real-hash")
        .await
        .unwrap()
        .unwrap();
    let minted = token::mint().unwrap();
    repo::create_token(pool, user, 0, "tests", &minted.hash)
        .await
        .unwrap()
        .unwrap();

    minted.secret
}

async fn call(
    app: &Router,
    method: Method,
    uri: &str,
    secret: Option<&str>,
    body: Option<Value>,
) -> Response {
    let mut request = Request::builder()
        .method(method)
        .uri(uri)
        .header("x-forwarded-for", "203.0.113.10")
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(secret) = secret {
        request = request.header(header::AUTHORIZATION, format!("Bearer {secret}"));
    }
    let body = body.map(|value| value.to_string()).unwrap_or_default();

    app.clone()
        .oneshot(request.body(Body::from(body)).unwrap())
        .await
        .unwrap()
}

/// Follows `path` as a browser on `host` would.
async fn visit(app: &Router, host: &str, path: &str) -> Response {
    let request = Request::builder()
        .uri(format!("/{path}"))
        .header(header::HOST, host)
        .body(Body::empty())
        .unwrap();

    app.clone().oneshot(request).await.unwrap()
}

fn assert_redirects(response: &Response, to: &str) {
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(response.headers().get(header::LOCATION).unwrap(), to);
}

async fn read<T: DeserializeOwned>(response: Response) -> T {
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap()
}

async fn connect(app: &Router, secret: &str, host: &str, reserved: &[&str]) -> DomainSummary {
    let body = json!({ "host": host, "reserved_names": reserved });
    read(call(app, Method::POST, "/v1/domains", Some(secret), Some(body)).await).await
}

async fn verify(app: &Router, secret: &str, host: &str) -> Response {
    let uri = format!("/v1/domains/{host}/verify");
    call(app, Method::POST, &uri, Some(secret), None).await
}

/// A router whose DNS publishes the records of these domains, quoted as a resolver
/// returns them.
fn publishing(pool: &PgPool, domains: &[&DomainSummary]) -> Router {
    let records = domains
        .iter()
        .map(|domain| format!("\"{}\"", domain.txt_value))
        .collect();
    app(pool.clone(), Cache::disabled(), records)
}

async fn prove(pool: &PgPool, secret: &str, host: &str) {
    let domain = connect(&plain_app(pool), secret, host, &[]).await;
    let dns = publishing(pool, &[&domain]);
    let proved: DomainSummary = read(verify(&dns, secret, host).await).await;
    assert!(proved.verified_at.is_some());
}

async fn create(
    app: &Router,
    secret: Option<&str>,
    url: &str,
    host: &str,
    alias: &str,
) -> Response {
    let body = json!({ "url": url, "domain": host, "alias": alias });
    call(app, Method::POST, "/v1/shorten", secret, Some(body)).await
}

async fn named(app: &Router, secret: &str, url: &str, host: &str, alias: &str) -> ShortenResponse {
    read(create(app, Some(secret), url, host, alias).await).await
}

async fn generated(app: &Router, secret: &str, url: &str) -> ShortenResponse {
    let body = json!({ "url": url });
    read(call(app, Method::POST, "/v1/shorten", Some(secret), Some(body)).await).await
}

async fn retarget(app: &Router, secret: &str, code: &str, url: &str) -> Response {
    let uri = format!("/v1/urls/{code}");
    let body = json!({ "url": url });
    call(app, Method::PATCH, &uri, Some(secret), Some(body)).await
}

async fn remove(app: &Router, secret: &str, code: &str) -> Response {
    let uri = format!("/v1/urls/{code}");
    call(app, Method::DELETE, &uri, Some(secret), None).await
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_domain_is_verified_only_once_its_record_is_published(pool: PgPool) {
    let owner = account(&pool, "ana@example.com").await;
    let silent = plain_app(&pool);
    let domain = connect(&silent, &owner, HOST, &[]).await;
    assert_eq!(domain.txt_name, format!("_oxid.{HOST}"));
    assert!(domain.txt_value.starts_with("oxid-verify="));

    let unpublished: DomainSummary = read(verify(&silent, &owner, HOST).await).await;
    assert_eq!(unpublished.verified_at, None);

    let wrong = app(
        pool.clone(),
        Cache::disabled(),
        vec!["oxid-verify=something-else".to_owned()],
    );
    let mismatched: DomainSummary = read(verify(&wrong, &owner, HOST).await).await;
    assert_eq!(mismatched.verified_at, None);

    let pending = create(&silent, Some(&owner), URL, HOST, "launch").await;
    assert_eq!(pending.status(), StatusCode::NOT_FOUND);

    let dns = publishing(&pool, &[&domain]);
    let proved: DomainSummary = read(verify(&dns, &owner, HOST).await).await;
    assert!(proved.verified_at.is_some());
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_name_redirects_on_the_host_it_was_created_on(pool: PgPool) {
    let owner = account(&pool, "ana@example.com").await;
    prove(&pool, &owner, HOST).await;
    let app = plain_app(&pool);

    let link = named(&app, &owner, URL, HOST, "launch").await;
    assert_eq!(link.short_url, format!("https://{HOST}/launch"));

    assert_redirects(&visit(&app, HOST, "launch").await, URL);
    assert_redirects(&visit(&app, "GO.Example.COM:443", "launch").await, URL);

    let missing = visit(&app, HOST, "nothing").await;
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    let unstorable = visit(&app, HOST, "%00").await;
    assert_eq!(unstorable.status(), StatusCode::NOT_FOUND);
}

#[sqlx::test(migrations = "../../migrations")]
async fn names_and_generated_codes_never_cross(pool: PgPool) {
    let owner = account(&pool, "ana@example.com").await;
    prove(&pool, &owner, HOST).await;
    let app = plain_app(&pool);

    let code = generated(&app, &owner, URL).await.code;
    let link = named(&app, &owner, URL, HOST, "launch").await;
    assert_ne!(link.code, code);
    assert_eq!(generated(&app, &owner, URL).await.code, code);

    assert_redirects(&visit(&app, MAIN_HOST, &code).await, URL);
    assert_redirects(&visit(&app, HOST, "launch").await, URL);
    for (host, path) in [
        (MAIN_HOST, link.code.as_str()),
        (MAIN_HOST, "launch"),
        (HOST, code.as_str()),
        (HOST, link.code.as_str()),
    ] {
        let response = visit(&app, host, path).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{host}/{path}");
    }

    let main_url = format!("{BASE_URL}/{code}");
    let page: LinkPage = read(call(&app, Method::GET, "/v1/urls", Some(&owner), None).await).await;
    let listed: Vec<(Option<&str>, &str)> = page
        .links
        .iter()
        .map(|link| (link.alias.as_deref(), link.short_url.as_str()))
        .collect();
    assert_eq!(
        listed,
        vec![
            (Some("launch"), link.short_url.as_str()),
            (None, main_url.as_str()),
        ]
    );
}

#[sqlx::test(migrations = "../../migrations")]
async fn repeating_a_request_is_the_same_link_and_another_url_conflicts(pool: PgPool) {
    let owner = account(&pool, "ana@example.com").await;
    prove(&pool, &owner, HOST).await;
    let app = plain_app(&pool);

    let first = named(&app, &owner, URL, HOST, "launch").await;
    let again = named(&app, &owner, URL, HOST, "launch").await;
    assert_eq!(first.code, again.code);

    let other = create(&app, Some(&owner), OTHER_URL, HOST, "launch").await;
    assert_eq!(other.status(), StatusCode::CONFLICT);
    assert_redirects(&visit(&app, HOST, "launch").await, URL);
}

#[sqlx::test(migrations = "../../migrations")]
async fn only_a_verified_domain_of_the_account_takes_names(pool: PgPool) {
    let owner = account(&pool, "ana@example.com").await;
    let other = account(&pool, "bruno@example.com").await;
    prove(&pool, &other, "bruno.example.com").await;
    let app = plain_app(&pool);
    connect(&app, &owner, HOST, &[]).await;

    for host in [
        HOST,
        "bruno.example.com",
        "nobody.example.com",
        "nul\0.example.com",
    ] {
        let response = create(&app, Some(&owner), URL, host, "launch").await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{host}");
    }

    let anonymous = create(&app, None, URL, HOST, "launch").await;
    assert_eq!(anonymous.status(), StatusCode::UNAUTHORIZED);

    for body in [
        json!({ "url": URL, "domain": HOST }),
        json!({ "url": URL, "alias": "launch" }),
    ] {
        let response = call(&app, Method::POST, "/v1/shorten", Some(&owner), Some(body)).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }
}

#[sqlx::test(migrations = "../../migrations")]
async fn reserved_and_malformed_names_are_refused(pool: PgPool) {
    let owner = account(&pool, "ana@example.com").await;
    prove(&pool, &owner, HOST).await;
    let app = plain_app(&pool);
    let domain = connect(&app, &owner, HOST, &["Blog"]).await;
    assert_eq!(domain.reserved_names, ["blog"]);
    assert!(domain.verified_at.is_some());

    let body = json!({ "host": HOST });
    let again: DomainSummary =
        read(call(&app, Method::POST, "/v1/domains", Some(&owner), Some(body)).await).await;
    assert_eq!(again.reserved_names, ["blog"]);

    for alias in ["v1", "health", "blog"] {
        let response = create(&app, Some(&owner), URL, HOST, alias).await;
        assert_eq!(response.status(), StatusCode::CONFLICT, "{alias}");
    }
    for alias in ["", "Launch", "-launch", "a/b"] {
        let response = create(&app, Some(&owner), URL, HOST, alias).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{alias:?}");
    }
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_new_destination_applies_at_once(pool: PgPool) {
    let owner = account(&pool, "ana@example.com").await;
    let host = fresh_host();
    prove(&pool, &owner, &host).await;
    let app = cached_app(&pool).await;
    let link = named(&app, &owner, URL, &host, "launch").await;
    assert_redirects(&visit(&app, &host, "launch").await, URL);

    let edited: OwnedLink = read(retarget(&app, &owner, &link.code, OTHER_URL).await).await;
    assert_eq!(edited.long_url, OTHER_URL);
    assert_eq!(edited.short_url, link.short_url);
    assert!(edited.url_changed_at.is_some());

    assert_redirects(&visit(&app, &host, "launch").await, OTHER_URL);

    let refused = retarget(&app, &owner, &link.code, "javascript:alert(1)").await;
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_name_asked_for_before_it_exists_works_as_soon_as_it_does(pool: PgPool) {
    let owner = account(&pool, "ana@example.com").await;
    let host = fresh_host();
    prove(&pool, &owner, &host).await;
    let app = cached_app(&pool).await;

    let early = visit(&app, &host, "launch").await;
    assert_eq!(early.status(), StatusCode::NOT_FOUND);

    named(&app, &owner, URL, &host, "launch").await;

    assert_redirects(&visit(&app, &host, "launch").await, URL);
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_removed_name_is_free_again(pool: PgPool) {
    let owner = account(&pool, "ana@example.com").await;
    let host = fresh_host();
    prove(&pool, &owner, &host).await;
    let app = cached_app(&pool).await;
    let link = named(&app, &owner, URL, &host, "launch").await;
    assert_redirects(&visit(&app, &host, "launch").await, URL);

    let removed = remove(&app, &owner, &link.code).await;
    assert_eq!(removed.status(), StatusCode::NO_CONTENT);
    let gone = visit(&app, &host, "launch").await;
    assert_eq!(gone.status(), StatusCode::NOT_FOUND);

    named(&app, &owner, OTHER_URL, &host, "launch").await;
    assert_redirects(&visit(&app, &host, "launch").await, OTHER_URL);
}

#[sqlx::test(migrations = "../../migrations")]
async fn only_the_owner_of_a_named_link_can_touch_it(pool: PgPool) {
    let owner = account(&pool, "ana@example.com").await;
    let other = account(&pool, "bruno@example.com").await;
    prove(&pool, &owner, HOST).await;
    let app = plain_app(&pool);
    let link = named(&app, &owner, URL, HOST, "launch").await;
    let code = generated(&app, &owner, URL).await.code;

    let stats = format!("/v1/urls/{}/stats", link.code);
    for response in [
        retarget(&app, &other, &link.code, OTHER_URL).await,
        remove(&app, &other, &link.code).await,
        call(&app, Method::GET, &stats, Some(&other), None).await,
        // A generated code is immutable, even for its owner.
        retarget(&app, &owner, &code, OTHER_URL).await,
        remove(&app, &owner, &code).await,
    ] {
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    assert_redirects(&visit(&app, HOST, "launch").await, URL);
    assert_redirects(&visit(&app, MAIN_HOST, &code).await, URL);
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_host_goes_to_whoever_proves_it(pool: PgPool) {
    let first = account(&pool, "ana@example.com").await;
    let second = account(&pool, "bruno@example.com").await;
    let app = plain_app(&pool);
    let claimed = connect(&app, &first, HOST, &[]).await;
    let proven = connect(&app, &second, HOST, &[]).await;
    let dns = publishing(&pool, &[&proven]);

    let unproven: DomainSummary = read(verify(&dns, &first, HOST).await).await;
    assert_eq!(unproven.verified_at, None);
    let verified: DomainSummary = read(verify(&dns, &second, HOST).await).await;
    assert!(verified.verified_at.is_some());

    let late = verify(&publishing(&pool, &[&claimed, &proven]), &first, HOST).await;
    assert_eq!(late.status(), StatusCode::CONFLICT);
    let refused = create(&app, Some(&first), URL, HOST, "launch").await;
    assert_eq!(refused.status(), StatusCode::NOT_FOUND);
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_domain_that_changed_hands_leaves_the_old_account(pool: PgPool) {
    let seller = account(&pool, "ana@example.com").await;
    let buyer = account(&pool, "bruno@example.com").await;
    let host = fresh_host();
    prove(&pool, &seller, &host).await;
    let app = cached_app(&pool).await;
    let sold = named(&app, &seller, URL, &host, "launch").await;

    prove(&pool, &buyer, &host).await;

    let old_name = visit(&plain_app(&pool), &host, "launch").await;
    assert_eq!(old_name.status(), StatusCode::NOT_FOUND);
    named(&app, &buyer, OTHER_URL, &host, "launch").await;

    // Both accounts have a link under this host and name, and the cache has one
    // entry for it.
    for response in [
        retarget(&app, &seller, &sold.code, URL).await,
        create(&app, Some(&seller), URL, &host, "launch").await,
    ] {
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }
    assert_redirects(&visit(&app, &host, "launch").await, OTHER_URL);
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_domain_with_links_stays(pool: PgPool) {
    let owner = account(&pool, "ana@example.com").await;
    prove(&pool, &owner, HOST).await;
    let app = plain_app(&pool);
    let link = named(&app, &owner, URL, HOST, "launch").await;
    let uri = format!("/v1/domains/{HOST}");

    let kept = call(&app, Method::DELETE, &uri, Some(&owner), None).await;
    assert_eq!(kept.status(), StatusCode::CONFLICT);

    remove(&app, &owner, &link.code).await;
    let removed = call(&app, Method::DELETE, &uri, Some(&owner), None).await;
    assert_eq!(removed.status(), StatusCode::NO_CONTENT);
}

#[sqlx::test(migrations = "../../migrations")]
async fn an_unreachable_database_is_unavailable_and_not_missing(pool: PgPool) {
    let app = plain_app(&pool);
    pool.close().await;
    let code = codec::shortcode(1).unwrap();

    for (host, path) in [(HOST, "launch"), (MAIN_HOST, code.as_str())] {
        let response = visit(&app, host, path).await;
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE, "{host}");
        assert!(response.headers().contains_key(header::RETRY_AFTER));
    }
}
