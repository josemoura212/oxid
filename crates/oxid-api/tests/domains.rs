//! Custom domains end to end: connect, prove, name a link, follow it.
//!
//! Postgres comes from `#[sqlx::test]` and API tokens are the credential, so only
//! the tests about a warm cache need Redis. Redis outlives each test database,
//! which is why those use a host no other run has.
#![allow(clippy::unwrap_used)]

use std::{
    num::NonZeroUsize,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use axum::{
    Json, Router,
    body::Body,
    extract::{Path, Query, State},
    http::{HeaderMap, Method, Request, StatusCode, header},
    response::Response,
    routing::{get, patch},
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
    configuration::{CacheSettings, EdgeSettings, RateLimitSettings},
    dns::Dns,
    edge::Edge,
    email::Mailer,
    repo, routes,
    state::AppState,
};
use oxid_shared::{
    AccountResponse, DomainSetup, DomainSummary, LinkPage, OwnedLink, ShortenResponse,
};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use sqlx::{
    PgPool,
    types::chrono::{DateTime, Utc},
};
use tower::ServiceExt;

const BASE_URL: &str = "https://oxid.test";
const MAIN_HOST: &str = "oxid.test";
const HOST: &str = "go.example.com";
const DEFAULT_REDIS: &str = "redis://127.0.0.1:6381";
const URL: &str = "https://example.com/first";
const OTHER_URL: &str = "https://example.com/second";

/// `records` is what every TXT lookup answers.
fn app(pool: PgPool, cache: Cache, records: Vec<String>) -> Router {
    managed_app(pool, cache, records, None)
}

fn managed_app(pool: PgPool, cache: Cache, records: Vec<String>, edge: Option<Edge>) -> Router {
    build_app(pool, cache, records, edge, None)
}

fn app_open_to(pool: &PgPool, account: i64) -> Router {
    build_app(
        pool.clone(),
        Cache::disabled(),
        Vec::new(),
        None,
        Some(account),
    )
}

fn build_app(
    pool: PgPool,
    cache: Cache,
    records: Vec<String>,
    edge: Option<Edge>,
    domains_account: Option<i64>,
) -> Router {
    let state = Arc::new(AppState {
        db_pool: pool,
        cache,
        sessions: SessionStore::disabled(),
        tokens: OneTimeTokens::disabled(),
        mailer: Mailer::disabled(),
        site_url: BASE_URL.to_owned(),
        dns: Dns::Fixed(records),
        edge,
        domain_connect: None,
        require_confirmation: true,
        base_url: BASE_URL.to_owned(),
        proxy_hops: NonZeroUsize::MIN,
        domains_account,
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
    let body = body.map_or_default(|value| value.to_string());

    app.clone()
        .oneshot(request.body(Body::from(body)).unwrap())
        .await
        .unwrap()
}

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

/// What the CDN's API holds, answering the way the real one was seen to.
#[derive(Default)]
struct FakeCdn {
    hosts: Vec<FakeHost>,
    /// Hosts of other people, that only the total shows.
    others: usize,
    rechecks: usize,
    broken: bool,
}

struct FakeHost {
    sent: Registration,
    status: &'static str,
    certificate: &'static str,
    created_at: String,
}

#[derive(Clone, Deserialize)]
struct Registration {
    hostname: String,
    custom_origin_server: String,
    ssl: Value,
}

type Cdn = Arc<Mutex<FakeCdn>>;

async fn cdn_list(
    State(cdn): State<Cdn>,
    headers: HeaderMap,
    Query(filter): Query<Vec<(String, String)>>,
) -> (StatusCode, Json<Value>) {
    let cdn = cdn.lock().unwrap();
    if headers
        .get(header::AUTHORIZATION)
        .is_none_or(|sent| sent != "Bearer token")
    {
        return (StatusCode::UNAUTHORIZED, Json(json!({})));
    }
    if cdn.broken {
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({})));
    }
    let wanted = filter.iter().find(|(key, _)| key == "hostname");
    let found: Vec<Value> = cdn
        .hosts
        .iter()
        .filter(|host| wanted.is_none_or(|(_, name)| host.sent.hostname == *name))
        .map(|host| {
            json!({
                "id": host.sent.hostname,
                "hostname": host.sent.hostname,
                "status": host.status,
                "ssl": { "status": host.certificate },
                "created_at": host.created_at,
            })
        })
        .collect();
    let total = if wanted.is_some() {
        found.len()
    } else {
        found.len().saturating_add(cdn.others)
    };

    (
        StatusCode::OK,
        Json(json!({ "result": found, "result_info": { "total_count": total } })),
    )
}

async fn cdn_register(State(cdn): State<Cdn>, Json(sent): Json<Registration>) -> StatusCode {
    cdn.lock().unwrap().hosts.push(FakeHost {
        sent,
        status: "pending",
        certificate: "initializing",
        created_at: days_ago(0),
    });
    StatusCode::CREATED
}

fn days_ago(days: u64) -> String {
    let age = Duration::from_hours(days.saturating_mul(24));
    DateTime::<Utc>::from(SystemTime::now().checked_sub(age).unwrap()).to_rfc3339()
}

/// Puts a host there without going through the service.
fn hold(cdn: &Cdn, host: &str, status: &'static str, created_at: String) {
    cdn.lock().unwrap().hosts.push(FakeHost {
        sent: Registration {
            hostname: host.to_owned(),
            custom_origin_server: String::new(),
            ssl: Value::Null,
        },
        status,
        certificate: "active",
        created_at,
    });
}

fn held(cdn: &Cdn) -> Vec<String> {
    let cdn = cdn.lock().unwrap();
    cdn.hosts
        .iter()
        .map(|host| host.sent.hostname.clone())
        .collect()
}

async fn cdn_recheck(State(cdn): State<Cdn>, Path(_id): Path<String>) -> StatusCode {
    let mut cdn = cdn.lock().unwrap();
    cdn.rechecks = cdn.rechecks.saturating_add(1);
    StatusCode::OK
}

async fn cdn_remove(State(cdn): State<Cdn>, Path(id): Path<String>) -> StatusCode {
    cdn.lock()
        .unwrap()
        .hosts
        .retain(|host| host.sent.hostname != id);
    StatusCode::OK
}

async fn fake_cdn() -> (Cdn, Edge) {
    let cdn = Cdn::default();
    let api = Router::new()
        .route(
            "/zones/zone/custom_hostnames",
            get(cdn_list).post(cdn_register),
        )
        .route(
            "/zones/zone/custom_hostnames/{id}",
            patch(cdn_recheck).delete(cdn_remove),
        )
        .with_state(cdn.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, api).await });

    let edge = Edge::new(
        &format!("http://{address}"),
        &EdgeSettings {
            api_token: "token".to_owned().into(),
            zone_id: "zone".to_owned(),
            origin: "customers.oxid.test".to_owned(),
        },
    );
    (cdn, edge)
}

/// The domain connected, with its record published and the edge in charge of it.
async fn managed(pool: &PgPool, secret: &str, edge: Edge) -> Router {
    let domain = connect(&plain_app(pool), secret, HOST, &[]).await;
    managed_app(
        pool.clone(),
        Cache::disabled(),
        vec![domain.txt_value],
        Some(edge),
    )
}

async fn disconnect(app: &Router, secret: &str) -> StatusCode {
    let uri = format!("/v1/domains/{HOST}");
    call(app, Method::DELETE, &uri, Some(secret), None)
        .await
        .status()
}

async fn listed(app: &Router, secret: &str) -> DomainSummary {
    let domains: Vec<DomainSummary> =
        read(call(app, Method::GET, "/v1/domains", Some(secret), None).await).await;
    domains.into_iter().next().unwrap()
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_proved_domain_is_registered_once_and_opens_when_the_edge_says_so(pool: PgPool) {
    let owner = account(&pool, "ana@example.com").await;
    let (cdn, edge) = fake_cdn().await;
    let app = managed(&pool, &owner, edge).await;

    let proved: DomainSummary = read(verify(&app, &owner, HOST).await).await;
    assert!(proved.verified_at.is_some());
    assert_eq!(proved.live, Some(false));
    let sent = cdn.lock().unwrap().hosts[0].sent.clone();
    assert_eq!(sent.hostname, HOST);
    assert_eq!(sent.custom_origin_server, "customers.oxid.test");
    assert_eq!(sent.ssl["method"], "http");

    // Pointed here, and the certificate still on its way.
    cdn.lock().unwrap().hosts[0].status = "active";
    let waiting: DomainSummary = read(verify(&app, &owner, HOST).await).await;
    assert_eq!(waiting.live, Some(false));
    assert_eq!(cdn.lock().unwrap().rechecks, 1);

    cdn.lock().unwrap().hosts[0].certificate = "active";
    let open: DomainSummary = read(verify(&app, &owner, HOST).await).await;
    assert_eq!(open.live, Some(true));
    assert_eq!(listed(&app, &owner).await.live, Some(true));
    assert_eq!(cdn.lock().unwrap().hosts.len(), 1);

    // The edge drops a domain that stopped pointing here. Checking brings it back.
    cdn.lock().unwrap().hosts.clear();
    let dropped: DomainSummary = read(verify(&app, &owner, HOST).await).await;
    assert_eq!(dropped.live, Some(false));
    assert_eq!(cdn.lock().unwrap().hosts.len(), 1);
}

#[sqlx::test(migrations = "../../migrations")]
async fn nothing_reaches_the_edge_before_the_proof(pool: PgPool) {
    let owner = account(&pool, "ana@example.com").await;
    let (cdn, edge) = fake_cdn().await;
    connect(&plain_app(&pool), &owner, HOST, &[]).await;
    let app = managed_app(pool, Cache::disabled(), Vec::new(), Some(edge));

    let unproved: DomainSummary = read(verify(&app, &owner, HOST).await).await;
    assert_eq!(unproved.verified_at, None);
    assert_eq!(cdn.lock().unwrap().hosts.len(), 0);
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_full_or_failing_edge_is_said_and_keeps_the_proof(pool: PgPool) {
    let owner = account(&pool, "ana@example.com").await;
    let (cdn, edge) = fake_cdn().await;
    let app = managed(&pool, &owner, edge).await;

    cdn.lock().unwrap().others = 100;
    let full = verify(&app, &owner, HOST).await;
    assert_eq!(full.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(cdn.lock().unwrap().hosts.len(), 0);

    let domain = listed(&app, &owner).await;
    assert!(domain.verified_at.is_some());
    assert_eq!(domain.live, Some(false));

    cdn.lock().unwrap().broken = true;
    let failed = verify(&app, &owner, HOST).await;
    assert_eq!(failed.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(disconnect(&app, &owner).await, StatusCode::NO_CONTENT);
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_full_edge_gives_the_place_of_the_oldest_abandoned_domain(pool: PgPool) {
    let owner = account(&pool, "ana@example.com").await;
    let (cdn, edge) = fake_cdn().await;
    let app = managed(&pool, &owner, edge).await;
    cdn.lock().unwrap().others = 100;
    hold(&cdn, "working.example.net", "active", days_ago(90));
    hold(&cdn, "new.example.net", "pending", days_ago(6));
    hold(&cdn, "renewing.example.net", "active", days_ago(90));
    cdn.lock().unwrap().hosts[2].certificate = "pending_validation";

    hold(&cdn, "moved.example.net", "moved", days_ago(60));

    let full = verify(&app, &owner, HOST).await;
    assert_eq!(full.status(), StatusCode::SERVICE_UNAVAILABLE);

    hold(&cdn, "later.example.net", "pending", days_ago(8));
    hold(&cdn, "never.example.net", "pending", days_ago(30));
    assert_eq!(verify(&app, &owner, HOST).await.status(), StatusCode::OK);
    assert_eq!(
        held(&cdn),
        [
            "working.example.net",
            "new.example.net",
            "renewing.example.net",
            "moved.example.net",
            "later.example.net",
            HOST
        ]
    );
}

#[sqlx::test(migrations = "../../migrations")]
async fn one_site_cannot_take_the_whole_edge(pool: PgPool) {
    let owner = account(&pool, "ana@example.com").await;
    let (cdn, edge) = fake_cdn().await;
    let app = managed(&pool, &owner, edge).await;
    hold(&cdn, "a.example.com", "active", days_ago(90));
    hold(&cdn, "b.example.com", "active", days_ago(90));
    hold(&cdn, "c.d.example.com", "active", days_ago(90));
    hold(&cdn, "example.com", "pending", days_ago(1));
    hold(&cdn, "abandoned.example.com", "pending", days_ago(30));
    hold(&cdn, "abandoned.example.net", "pending", days_ago(60));

    assert_eq!(verify(&app, &owner, HOST).await.status(), StatusCode::OK);
    assert_eq!(
        held(&cdn),
        [
            "a.example.com",
            "b.example.com",
            "c.d.example.com",
            "example.com",
            "abandoned.example.net",
            HOST
        ]
    );

    cdn.lock().unwrap().hosts.pop();
    hold(&cdn, "e.example.com", "active", days_ago(90));
    let crowded = verify(&app, &owner, HOST).await;
    assert_eq!(crowded.status(), StatusCode::CONFLICT);
    assert!(listed(&app, &owner).await.verified_at.is_some());
}

#[sqlx::test(migrations = "../../migrations")]
async fn only_the_holder_takes_the_domain_off_the_edge(pool: PgPool) {
    let holder = account(&pool, "ana@example.com").await;
    let other = account(&pool, "bruno@example.com").await;
    let (cdn, edge) = fake_cdn().await;
    let app = managed(&pool, &holder, edge).await;
    verify(&app, &holder, HOST).await;
    connect(&app, &other, HOST, &[]).await;

    assert_eq!(disconnect(&app, &other).await, StatusCode::NO_CONTENT);
    assert_eq!(cdn.lock().unwrap().hosts.len(), 1);

    assert_eq!(disconnect(&app, &holder).await, StatusCode::NO_CONTENT);
    assert_eq!(cdn.lock().unwrap().hosts.len(), 0);
}

#[sqlx::test(migrations = "../../migrations")]
async fn the_setup_link_is_absent_without_a_key_and_private_to_the_account(pool: PgPool) {
    let owner = account(&pool, "ana@example.com").await;
    let stranger = account(&pool, "bia@example.com").await;
    let app = plain_app(&pool);
    connect(&app, &owner, HOST, &[]).await;
    let uri = format!("/v1/domains/{HOST}/setup");

    let answer = call(&app, Method::GET, &uri, Some(&owner), None).await;
    assert_eq!(answer.status(), StatusCode::OK);
    assert_eq!(read::<DomainSetup>(answer).await.url, None);

    let answer = call(&app, Method::GET, &uri, Some(&stranger), None).await;
    assert_eq!(answer.status(), StatusCode::NOT_FOUND);
}

#[sqlx::test(migrations = "../../migrations")]
async fn domains_can_be_kept_to_one_account(pool: PgPool) {
    let chosen = account(&pool, "ana@example.com").await;
    let other = account(&pool, "bia@example.com").await;
    let id = sqlx::query_scalar("SELECT id FROM users WHERE email = 'ana@example.com'")
        .fetch_one(&pool)
        .await
        .unwrap();
    let app = app_open_to(&pool, id);

    for (secret, open, status) in [
        (&chosen, true, StatusCode::OK),
        (&other, false, StatusCode::BAD_REQUEST),
    ] {
        let me: AccountResponse =
            read(call(&app, Method::GET, "/v1/me", Some(secret), None).await).await;
        assert_eq!(me.domains, open);

        let body = json!({ "host": HOST });
        let answer = call(&app, Method::POST, "/v1/domains", Some(secret), Some(body)).await;
        assert_eq!(answer.status(), status);
    }
}
