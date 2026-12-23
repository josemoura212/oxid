//! What ends a session, a reset link and an API token, over the real router with a
//! real Postgres and Redis.
//!
//! `tests/auth.rs` covers the account flow itself. This file covers the
//! guarantees that must hold when Redis loses keys, a store stops answering, or
//! two requests overlap.
#![allow(clippy::unwrap_used)]

use std::{
    io,
    num::NonZeroUsize,
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode, header},
    response::Response,
};
use oxid::{
    analytics::{ClickSink, ClickTx},
    auth::{
        onetime::OneTimeTokens,
        password::{Decoy, Hasher},
        session::SessionStore,
    },
    cache::{self, Cache},
    configuration::{CacheSettings, RateLimitSettings},
    dns::Dns,
    email::Mailer,
    routes,
    state::AppState,
};
use oxid_shared::MAX_PASSWORD_LEN;
use redis::{AsyncCommands, aio::ConnectionManager};
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    task::{JoinHandle, JoinSet},
};
use tower::ServiceExt;

const BASE_URL: &str = "https://oxid.test";
const CLIENT_IP: &str = "203.0.113.42";

const EMAIL: &str = "ana@example.com";
const PASSWORD: &str = "a-long-enough-password";
const NEW_PASSWORD: &str = "an-even-longer-password";

const DEFAULT_REDIS: &str = "redis://127.0.0.1:6381";

fn redis_address() -> (String, u16) {
    let url = std::env::var("OXID_TEST_REDIS").unwrap_or_else(|_| DEFAULT_REDIS.to_owned());
    let url = url.strip_prefix("redis://").unwrap_or(&url);
    let (host, port) = url.rsplit_once(':').unwrap();

    (host.to_owned(), port.parse().unwrap())
}

async fn connect(host: String, port: u16) -> ConnectionManager {
    cache::connect(&CacheSettings {
        host,
        port,
        negative_ttl_seconds: 60,
        connect_timeout_seconds: 2,
    })
    .await
    .unwrap()
}

async fn redis() -> ConnectionManager {
    let (host, port) = redis_address();
    connect(host, port).await
}

/// The same Redis through a local proxy. Stopping the task closes the port and
/// every connection, which is what an outage looks like from here.
async fn redis_with_a_switch() -> (ConnectionManager, JoinHandle<()>) {
    let (host, port) = redis_address();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let local_port = listener.local_addr().unwrap().port();

    let proxy = tokio::spawn(async move {
        let mut links = JoinSet::new();
        while let Ok((mut client, _)) = listener.accept().await {
            let mut upstream = TcpStream::connect((host.as_str(), port)).await.unwrap();
            links.spawn(
                async move { tokio::io::copy_bidirectional(&mut client, &mut upstream).await },
            );
        }
    });

    (connect("127.0.0.1".to_owned(), local_port).await, proxy)
}

async fn stop(proxy: JoinHandle<()>) {
    proxy.abort();
    assert!(proxy.await.is_err(), "the proxy must end by being stopped");
}

/// The same Redis through a proxy that drops the connection instead of passing
/// `command` on, so one operation fails while the ones before it work.
async fn redis_dropping(command: &'static [u8]) -> ConnectionManager {
    let (host, port) = redis_address();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let local_port = listener.local_addr().unwrap().port();

    tokio::spawn(async move {
        while let Ok((mut client, _)) = listener.accept().await {
            let mut upstream = TcpStream::connect((host.as_str(), port)).await.unwrap();
            tokio::spawn(async move {
                let (mut from_client, mut to_client) = client.split();
                let (mut from_redis, mut to_redis) = upstream.split();
                let requests = async {
                    let mut buffer = [0; 4096];
                    while let Ok(read @ 1..) = from_client.read(&mut buffer).await {
                        let chunk = buffer.get(..read).unwrap();
                        let refused = chunk.windows(command.len()).any(|part| part == command);
                        if refused || to_redis.write_all(chunk).await.is_err() {
                            break;
                        }
                    }
                };
                tokio::select! {
                    () = requests => {}
                    _ = tokio::io::copy(&mut from_redis, &mut to_client) => {}
                }
            });
        }
    });

    connect("127.0.0.1".to_owned(), local_port).await
}

#[derive(Debug, Clone, Default)]
struct Logs(Arc<Mutex<Vec<u8>>>);

impl Logs {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }

    /// Messages logged for `address`, once the background sends have had a turn.
    async fn messages_to(&self, address: &str) -> usize {
        tokio::time::sleep(Duration::from_millis(100)).await;
        self.text().matches(&format!("to={address} ")).count()
    }
}

impl io::Write for Logs {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buffer);
        Ok(buffer.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// What this binary has logged since the first call.
///
/// The disabled mailer puts its messages there. The subscriber is global: a scoped
/// one can miss a call site that another test's thread reached first.
fn logs() -> &'static Logs {
    static LOGS: OnceLock<Logs> = OnceLock::new();
    LOGS.get_or_init(|| {
        let logs = Logs::default();
        let writer = logs.clone();
        tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .init();
        logs
    })
}

/// Unique per test and per run. The database name alone repeats from one run to
/// the next, and links and message counts outlive a run in Redis.
async fn namespace(pool: &PgPool) -> String {
    let database = sqlx::query_scalar!("SELECT current_database()")
        .fetch_one(pool)
        .await
        .unwrap()
        .unwrap();

    format!("{database}-{}", std::process::id())
}

/// Each store takes its own connection so a test can break one alone.
async fn app_with(pool: &PgPool, sessions: ConnectionManager, tokens: ConnectionManager) -> Router {
    let ns = namespace(pool).await;

    let state = AppState {
        db_pool: pool.clone(),
        cache: Cache::disabled(),
        sessions: SessionStore::with_namespace(sessions, 3600, &ns),
        tokens: OneTimeTokens::with_namespace(tokens, &ns),
        mailer: Mailer::disabled(),
        site_url: BASE_URL.to_owned(),
        dns: Dns::Fixed(Vec::new()),
        edge: None,
        domain_connect: None,
        require_confirmation: true,
        base_url: BASE_URL.to_owned(),
        proxy_hops: NonZeroUsize::MIN,
        domains_account: None,
        clicks: ClickSink::disabled(),
        clicks_tx: ClickTx::disabled(),
        hasher: Hasher::new(4, Duration::from_secs(5), Decoy::generate().unwrap()),
        secure_cookies: false,
        session_ttl_seconds: 3600,
    };
    let rate_limit = RateLimitSettings {
        shorten_per_second: 1_000,
        shorten_burst: 10_000,
        login_per_second: 1_000,
        login_burst: 10_000,
        email_per_second: 1_000,
        email_burst: 10_000,
        hash_concurrency: 4,
        hash_wait_ms: 5_000,
    };

    routes::router(Arc::new(state), rate_limit).unwrap()
}

async fn app(pool: &PgPool) -> Router {
    app_with(pool, redis().await, redis().await).await
}

/// `cookie` is empty for an anonymous request.
async fn send(app: &Router, method: &str, path: &str, cookie: &str, body: &Value) -> Response {
    let request = Request::builder()
        .method(method)
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::COOKIE, cookie)
        .header("x-forwarded-for", CLIENT_IP)
        .body(Body::from(body.to_string()))
        .unwrap();

    app.clone().oneshot(request).await.unwrap()
}

async fn status_of(app: &Router, path: &str, cookie: &str) -> StatusCode {
    send(app, "GET", path, cookie, &json!({})).await.status()
}

async fn sign_up(app: &Router, pool: &PgPool) -> String {
    let credentials = json!({ "email": EMAIL, "password": PASSWORD });
    let response = send(app, "POST", "/v1/signup", "", &credentials).await;
    assert_eq!(response.status(), StatusCode::OK);

    sqlx::query!("UPDATE users SET email_verified_at = now()")
        .execute(pool)
        .await
        .unwrap();

    sign_in(app, PASSWORD).await
}

/// Returns the `name=value` pair to send back as a `Cookie` header.
async fn sign_in(app: &Router, password: &str) -> String {
    let credentials = json!({ "email": EMAIL, "password": password });
    let response = send(app, "POST", "/v1/login", "", &credentials).await;
    assert_eq!(response.status(), StatusCode::OK, "sign-in must succeed");

    let cookie = response.headers().get(header::SET_COOKIE).unwrap();
    let (pair, _) = cookie.to_str().unwrap().split_once(';').unwrap();
    pair.to_owned()
}

async fn user_id(pool: &PgPool) -> i64 {
    sqlx::query_scalar!("SELECT id FROM users")
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Asks for a reset link and returns every one that is live.
async fn request_reset(app: &Router, pool: &PgPool) -> Vec<String> {
    let response = send(
        app,
        "POST",
        "/v1/forgot-password",
        "",
        &json!({ "email": EMAIL }),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);

    live_links(pool, "r").await
}

async fn live_links(pool: &PgPool, purpose: &str) -> Vec<String> {
    let prefix = format!("{}:ot:{purpose}:", namespace(pool).await);
    let keys: Vec<String> = redis().await.keys(format!("{prefix}*")).await.unwrap();

    keys.iter()
        .filter_map(|key| key.strip_prefix(&prefix))
        .map(str::to_owned)
        .collect()
}

async fn spend_reset(app: &Router, token: &str) -> StatusCode {
    let body = json!({ "token": token, "password": NEW_PASSWORD });
    send(app, "POST", "/v1/reset-password", "", &body)
        .await
        .status()
}

async fn change_password(app: &Router, pool: &PgPool) {
    let links = request_reset(app, pool).await;
    assert_eq!(
        spend_reset(app, links.first().unwrap()).await,
        StatusCode::NO_CONTENT
    );
}

async fn evict_session_index(pool: &PgPool) {
    let key = format!("{}:u:{}", namespace(pool).await, user_id(pool).await);
    let removed: i64 = redis().await.del(key).await.unwrap();
    assert_eq!(removed, 1, "the index must have existed");
}

async fn stored_session(pool: &PgPool, cookie: &str) -> Option<String> {
    let (_, id) = cookie.split_once('=').unwrap();
    let key = format!("{}:s:{id}", namespace(pool).await);
    redis().await.get(key).await.unwrap()
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_password_change_ends_a_session_missing_from_the_index(pool: PgPool) {
    let app = app(&pool).await;
    let cookie = sign_up(&app, &pool).await;
    evict_session_index(&pool).await;

    change_password(&app, &pool).await;

    assert_eq!(
        status_of(&app, "/v1/me", &cookie).await,
        StatusCode::UNAUTHORIZED
    );
}

#[sqlx::test(migrations = "../../migrations")]
async fn signing_out_everywhere_ends_a_session_missing_from_the_index(pool: PgPool) {
    let app = app(&pool).await;
    let here = sign_up(&app, &pool).await;
    let elsewhere = sign_in(&app, PASSWORD).await;
    evict_session_index(&pool).await;

    let response = send(&app, "POST", "/v1/logout-all", &here, &json!({})).await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);

    for cookie in [&here, &elsewhere] {
        assert_eq!(
            status_of(&app, "/v1/me", cookie).await,
            StatusCode::UNAUTHORIZED
        );
    }
}

/// The key is written by hand, as a login that verified the old password would
/// store it after the change.
#[sqlx::test(migrations = "../../migrations")]
async fn a_login_overtaken_by_a_password_change_gets_no_session(pool: PgPool) {
    let app = app(&pool).await;
    sign_up(&app, &pool).await;
    change_password(&app, &pool).await;

    let key = format!("{}:s:late", namespace(&pool).await);
    let _: () = redis()
        .await
        .set_ex(key, user_id(&pool).await, 60)
        .await
        .unwrap();

    assert_eq!(
        status_of(&app, "/v1/me", "oxid_session=late").await,
        StatusCode::UNAUTHORIZED
    );
}

/// The previous release reads the stored value as an integer, so an ordinary
/// session has to stay one.
#[sqlx::test(migrations = "../../migrations")]
async fn a_session_carries_its_epoch_only_once_there_is_one(pool: PgPool) {
    let app = app(&pool).await;
    let before = sign_up(&app, &pool).await;
    let id = user_id(&pool).await;
    assert_eq!(stored_session(&pool, &before).await, Some(id.to_string()));

    change_password(&app, &pool).await;

    let after = sign_in(&app, NEW_PASSWORD).await;
    assert_eq!(stored_session(&pool, &after).await, Some(format!("{id}:1")));
    assert_eq!(status_of(&app, "/v1/me", &after).await, StatusCode::OK);
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_session_that_cannot_be_checked_is_unavailable(pool: PgPool) {
    let app = app(&pool).await;
    let cookie = sign_up(&app, &pool).await;

    pool.close().await;

    for path in ["/v1/session", "/v1/me"] {
        assert_eq!(
            status_of(&app, path, &cookie).await,
            StatusCode::SERVICE_UNAVAILABLE,
            "{path}"
        );
    }
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_password_change_does_not_depend_on_the_session_store(pool: PgPool) {
    let (sessions, proxy) = redis_with_a_switch().await;
    let cut_off = app_with(&pool, sessions, redis().await).await;
    let healthy = app(&pool).await;
    let cookie = sign_up(&healthy, &pool).await;

    stop(proxy).await;
    change_password(&cut_off, &pool).await;

    assert_eq!(
        status_of(&healthy, "/v1/me", &cookie).await,
        StatusCode::UNAUTHORIZED
    );
}

async fn wait_for_a_blocked_query(pool: &PgPool) {
    for _ in 0..100 {
        let blocked = sqlx::query_scalar!(
            r#"
            SELECT count(*) AS "count!"
            FROM pg_stat_activity
            WHERE datname = current_database() AND wait_event_type = 'Lock'
            "#
        )
        .fetch_one(pool)
        .await
        .unwrap();

        if blocked > 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// The token request passes the session check while the password change is still
/// uncommitted, and only then reaches the insert.
#[sqlx::test(migrations = "../../migrations")]
async fn a_token_requested_during_a_password_change_is_refused(pool: PgPool) {
    let app = app(&pool).await;
    let cookie = sign_up(&app, &pool).await;

    let mut change = pool.begin().await.unwrap();
    sqlx::query!("UPDATE users SET session_epoch = session_epoch + 1")
        .execute(&mut *change)
        .await
        .unwrap();

    let request = tokio::spawn(async move {
        send(
            &app,
            "POST",
            "/v1/tokens",
            &cookie,
            &json!({ "name": "laptop" }),
        )
        .await
        .status()
    });
    wait_for_a_blocked_query(&pool).await;
    change.commit().await.unwrap();

    assert_eq!(request.await.unwrap(), StatusCode::UNAUTHORIZED);

    let tokens = sqlx::query_scalar!(r#"SELECT count(*) AS "count!" FROM api_tokens"#)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(tokens, 0);
}

#[sqlx::test(migrations = "../../migrations")]
async fn reset_links_coexist_until_one_is_used(pool: PgPool) {
    let app = app(&pool).await;
    sign_up(&app, &pool).await;

    request_reset(&app, &pool).await;
    let links = request_reset(&app, &pool).await;
    assert_eq!(links.len(), 2, "both links must be live");

    let (used, other) = (links.first().unwrap(), links.last().unwrap());
    let check = format!("/v1/reset-password?token={other}");
    assert_eq!(status_of(&app, &check, "").await, StatusCode::NO_CONTENT);

    assert_eq!(spend_reset(&app, used).await, StatusCode::NO_CONTENT);

    assert_eq!(status_of(&app, &check, "").await, StatusCode::BAD_REQUEST);
    assert_eq!(spend_reset(&app, other).await, StatusCode::BAD_REQUEST);
}

#[sqlx::test(migrations = "../../migrations")]
async fn signing_out_everywhere_leaves_a_reset_link_working(pool: PgPool) {
    let app = app(&pool).await;
    let cookie = sign_up(&app, &pool).await;
    let links = request_reset(&app, &pool).await;

    let response = send(&app, "POST", "/v1/logout-all", &cookie, &json!({})).await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);

    let link = links.first().unwrap();
    assert_eq!(spend_reset(&app, link).await, StatusCode::NO_CONTENT);
}

/// The previous release stores the bare user id.
#[sqlx::test(migrations = "../../migrations")]
async fn a_reset_link_from_the_previous_release_still_works(pool: PgPool) {
    let app = app(&pool).await;
    sign_up(&app, &pool).await;

    let key = format!("{}:ot:r:earlier", namespace(&pool).await);
    let _: () = redis()
        .await
        .set_ex(key, user_id(&pool).await, 60)
        .await
        .unwrap();

    assert_eq!(spend_reset(&app, "earlier").await, StatusCode::NO_CONTENT);
}

#[sqlx::test(migrations = "../../migrations")]
async fn signing_out_fails_when_the_session_could_not_be_removed(pool: PgPool) {
    let (sessions, proxy) = redis_with_a_switch().await;
    let cut_off = app_with(&pool, sessions, redis().await).await;
    let healthy = app(&pool).await;
    let cookie = sign_up(&healthy, &pool).await;

    stop(proxy).await;
    let failed = send(&cut_off, "POST", "/v1/logout", &cookie, &json!({})).await;

    assert_eq!(failed.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert!(
        failed.headers().get(header::SET_COOKIE).is_none(),
        "the cookie must survive for another attempt"
    );

    let retried = send(&healthy, "POST", "/v1/logout", &cookie, &json!({})).await;
    assert_eq!(retried.status(), StatusCode::NO_CONTENT);
    assert_eq!(stored_session(&pool, &cookie).await, None);
}

/// An account written straight to its row, for what signup would not create.
async fn insert_account(pool: &PgPool, email: &str, password: &str) {
    let hash = oxid::auth::password::hash(password).unwrap();
    sqlx::query!(
        "INSERT INTO users (email, password_hash, email_verified_at)
         VALUES ($1::text::citext, $2, now())",
        email,
        hash
    )
    .execute(pool)
    .await
    .unwrap();
}

async fn login_status(app: &Router, email: &str, password: &str) -> StatusCode {
    let credentials = json!({ "email": email, "password": password });
    send(app, "POST", "/v1/login", "", &credentials)
        .await
        .status()
}

async fn mint_token(app: &Router, cookie: &str) -> String {
    let body = json!({ "name": "laptop" });
    let response = send(app, "POST", "/v1/tokens", cookie, &body).await;
    assert_eq!(response.status(), StatusCode::CREATED);

    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let created: Value = serde_json::from_slice(&bytes).unwrap();
    let secret = created.get("secret").and_then(Value::as_str).unwrap();
    secret.to_owned()
}

async fn status_with_token(app: &Router, method: &str, path: &str, secret: &str) -> StatusCode {
    let request = Request::builder()
        .method(method)
        .uri(path)
        .header(header::AUTHORIZATION, format!("Bearer {secret}"))
        .body(Body::empty())
        .unwrap();

    app.clone().oneshot(request).await.unwrap().status()
}

#[sqlx::test(migrations = "../../migrations")]
async fn only_a_browser_session_signs_out_everywhere(pool: PgPool) {
    let app = app(&pool).await;
    let cookie = sign_up(&app, &pool).await;
    let secret = mint_token(&app, &cookie).await;

    assert_eq!(
        status_with_token(&app, "POST", "/v1/logout-all", &secret).await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(status_of(&app, "/v1/me", &cookie).await, StatusCode::OK);

    let response = send(&app, "POST", "/v1/logout-all", &cookie, &json!({})).await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        status_with_token(&app, "GET", "/v1/me", &secret).await,
        StatusCode::OK
    );
}

#[sqlx::test(migrations = "../../migrations")]
async fn each_flow_mails_an_address_five_times_an_hour(pool: PgPool) {
    const ADDRESS: &str = "capped@example.com";
    let logs = logs();
    let app = app(&pool).await;
    let ask = async |path: &str, email: &str| {
        let body = json!({ "email": email, "password": PASSWORD });
        send(&app, "POST", path, "", &body).await.status()
    };

    for _ in 0..6 {
        assert_eq!(ask("/v1/signup", ADDRESS).await, StatusCode::OK);
    }
    assert_eq!(logs.messages_to(ADDRESS).await, 5);

    for (path, mailed) in [("/v1/resend-verification", 10), ("/v1/forgot-password", 15)] {
        for spelling in [ADDRESS, " Capped@EXAMPLE.com "].repeat(3) {
            assert_eq!(ask(path, spelling).await, StatusCode::NO_CONTENT, "{path}");
        }
        assert_eq!(logs.messages_to(ADDRESS).await, mailed, "{path}");
    }

    let pattern = format!("{}:mail:*", namespace(&pool).await);
    let counters: Vec<String> = redis().await.keys(pattern).await.unwrap();
    assert_eq!(counters.len(), 6, "two counts per flow, for every spelling");
    for counter in &counters {
        assert!(!counter.contains('@'), "the store holds no address");
        let lifetime: i64 = redis().await.ttl(counter).await.unwrap();
        assert!((1..=3600).contains(&lifetime), "lifetime was {lifetime}");
    }

    let text = logs.text();
    let mut warnings = text
        .lines()
        .filter(|line| line.contains("message limit reached"))
        .peekable();
    assert!(warnings.peek().is_some());
    assert!(warnings.all(|line| !line.contains('@')));

    assert_eq!(ask("/v1/signup", "other@example.com").await, StatusCode::OK);
    assert_eq!(logs.messages_to("other@example.com").await, 1);
}

/// Locales disagree on the Kelvin sign: some fold it to `k`, others keep it apart.
#[sqlx::test(migrations = "../../migrations")]
async fn an_allowance_covers_what_the_database_calls_one_address(pool: PgPool) {
    const ADDRESS: &str = "kim@example.com";
    const LOOKALIKE: &str = "\u{212a}im@example.com";
    let app = app(&pool).await;

    for email in [ADDRESS, LOOKALIKE] {
        let body = json!({ "email": email });
        let response = send(&app, "POST", "/v1/forgot-password", "", &body).await;
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
    }

    let one_address = sqlx::query_scalar!(
        r#"SELECT $1::text::citext = $2::text::citext AS "same!""#,
        ADDRESS,
        LOOKALIKE
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let pattern = format!("{}:mail:*", namespace(&pool).await);
    let counters: Vec<String> = redis().await.keys(pattern).await.unwrap();
    assert_eq!(counters.len(), if one_address { 2 } else { 4 });
}

#[sqlx::test(migrations = "../../migrations")]
async fn tagged_addresses_count_as_one_inbox(pool: PgPool) {
    let app = app(&pool).await;
    let mut redis = redis().await;

    for (path, flow) in [
        ("/v1/signup", "signup"),
        ("/v1/resend-verification", "verify"),
        ("/v1/forgot-password", "reset"),
    ] {
        for email in ["ana+one@example.com", "ana+two@example.com"] {
            let body = json!({ "email": email, "password": PASSWORD });
            let response = send(&app, "POST", path, "", &body).await;
            assert!(response.status().is_success(), "{path}");
        }

        let pattern = format!("{}:mail:{flow}-inbox:*", namespace(&pool).await);
        let inboxes: Vec<String> = redis.keys(pattern).await.unwrap();
        assert_eq!(inboxes.len(), 1, "{path}");
        let count: u64 = redis.get(inboxes.first().unwrap()).await.unwrap();
        assert_eq!(count, 2, "{path}");
    }
}

#[sqlx::test(migrations = "../../migrations")]
async fn an_unreachable_session_store_is_not_a_signed_out_answer(pool: PgPool) {
    let cookie = sign_up(&app(&pool).await, &pool).await;
    let (sessions, proxy) = redis_with_a_switch().await;
    let cut_off = app_with(&pool, sessions, redis().await).await;
    stop(proxy).await;

    for path in ["/v1/session", "/v1/me"] {
        assert_eq!(
            status_of(&cut_off, path, &cookie).await,
            StatusCode::SERVICE_UNAVAILABLE,
            "{path}"
        );
    }
    assert_eq!(status_of(&cut_off, "/v1/session", "").await, StatusCode::OK);
}

#[sqlx::test(migrations = "../../migrations")]
async fn links_are_mailed_to_the_address_on_the_account(pool: PgPool) {
    const STORED: &str = "Stored.Address@example.com";
    let logs = logs();
    let app = app(&pool).await;

    let signup = json!({ "email": STORED, "password": PASSWORD });
    send(&app, "POST", "/v1/signup", "", &signup).await;
    let typed = json!({ "email": "stored.address@EXAMPLE.com" });
    for path in ["/v1/resend-verification", "/v1/forgot-password"] {
        let response = send(&app, "POST", path, "", &typed).await;
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
    }

    assert_eq!(logs.messages_to(STORED).await, 3);
}

#[sqlx::test(migrations = "../../migrations")]
async fn an_unreachable_link_store_answers_every_address_alike(pool: PgPool) {
    sign_up(&app(&pool).await, &pool).await;
    let (tokens, proxy) = redis_with_a_switch().await;
    let cut_off = app_with(&pool, redis().await, tokens).await;
    stop(proxy).await;

    for path in [
        "/v1/signup",
        "/v1/resend-verification",
        "/v1/forgot-password",
    ] {
        let mut answers = Vec::new();
        for email in [EMAIL, "nobody@example.com"] {
            let body = json!({ "email": email, "password": PASSWORD });
            let response = send(&cut_off, "POST", path, "", &body).await;
            let status = response.status();
            let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
            answers.push((status, bytes));
        }

        let known = answers.first().unwrap();
        assert_eq!(known.0, StatusCode::SERVICE_UNAVAILABLE, "{path}");
        assert_eq!(Some(known), answers.last(), "{path}");
    }
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_link_that_cannot_be_stored_leaves_the_answer_unchanged(pool: PgPool) {
    for (path, expected) in [
        ("/v1/signup", StatusCode::OK),
        ("/v1/resend-verification", StatusCode::NO_CONTENT),
        ("/v1/forgot-password", StatusCode::NO_CONTENT),
    ] {
        let tokens = redis_dropping(b"SETEX").await;
        let app = app_with(&pool, redis().await, tokens).await;
        let body = json!({ "email": EMAIL, "password": PASSWORD });

        let response = send(&app, "POST", path, "", &body).await;
        assert_eq!(response.status(), expected, "{path}");
    }

    for purpose in ["v", "r"] {
        assert!(live_links(&pool, purpose).await.is_empty(), "{purpose}");
    }
}

/// The stored hash is of the long password itself, so anything that verifies it
/// signs in.
#[sqlx::test(migrations = "../../migrations")]
async fn an_over_long_password_is_never_verified(pool: PgPool) {
    let app = app(&pool).await;
    let password = "a".repeat(MAX_PASSWORD_LEN + 1);
    insert_account(&pool, EMAIL, &password).await;

    assert_eq!(
        login_status(&app, EMAIL, &password).await,
        StatusCode::UNAUTHORIZED
    );
}

#[sqlx::test(migrations = "../../migrations")]
async fn signup_refuses_what_reads_as_a_list_or_a_header(pool: PgPool) {
    let app = app(&pool).await;

    for email in [
        "ana@example.com,bo.example",
        "ana@example.com;bo",
        "<ana@example.com>",
        "\"ana\"@example.com",
        "ana@bo@example.com",
        "ana@exam ple.com",
        "ana\u{7}@example.com",
    ] {
        let body = json!({ "email": email, "password": PASSWORD });
        let response = send(&app, "POST", "/v1/signup", "", &body).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{email:?}");
    }

    let stored = "ana,bo@example.com";
    insert_account(&pool, stored, PASSWORD).await;
    assert_eq!(login_status(&app, stored, PASSWORD).await, StatusCode::OK);
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_reset_link_is_checked_without_appearing_in_the_url(pool: PgPool) {
    let app = app(&pool).await;
    sign_up(&app, &pool).await;
    let links = request_reset(&app, &pool).await;
    let token = links.first().unwrap();

    for (sent, expected) in [
        (token.as_str(), StatusCode::NO_CONTENT),
        ("not-a-link", StatusCode::BAD_REQUEST),
    ] {
        let body = json!({ "token": sent });
        let response = send(&app, "POST", "/v1/reset-password/check", "", &body).await;
        assert_eq!(response.status(), expected);
        assert!(response.headers().contains_key("x-ratelimit-limit"));
    }

    let by_query = format!("/v1/reset-password?token={token}");
    assert_eq!(status_of(&app, &by_query, "").await, StatusCode::NO_CONTENT);
    assert_eq!(spend_reset(&app, token).await, StatusCode::NO_CONTENT);
}

/// `xmin` changes whenever the row is written, even with the same values.
#[sqlx::test(migrations = "../../migrations")]
async fn a_token_in_use_is_written_once_an_hour(pool: PgPool) {
    let app = app(&pool).await;
    let cookie = sign_up(&app, &pool).await;
    let secret = mint_token(&app, &cookie).await;
    let call = async || status_with_token(&app, "GET", "/v1/me", &secret).await;
    let version = async || {
        sqlx::query_scalar!(r#"SELECT xmin::text AS "xmin!" FROM api_tokens"#)
            .fetch_one(&pool)
            .await
            .unwrap()
    };

    assert_eq!(call().await, StatusCode::OK);
    let first = version().await;
    assert_eq!(call().await, StatusCode::OK);
    assert_eq!(version().await, first);

    sqlx::query!("UPDATE api_tokens SET last_used_at = last_used_at - interval '2 hours'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(call().await, StatusCode::OK);
    let current = sqlx::query_scalar!(
        r#"SELECT last_used_at = date_trunc('hour', now()) AS "current!" FROM api_tokens"#
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(current);
}
