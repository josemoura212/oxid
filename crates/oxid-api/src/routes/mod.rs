use std::{sync::Arc, time::Duration};

use anyhow::Context;
use axum::{
    Router,
    routing::{delete, get, patch, post},
};
use tower_governor::{GovernorLayer, governor::GovernorConfigBuilder};
use tower_http::trace::TraceLayer;

use self::client_ip::ClientIp;
use crate::{
    codec,
    configuration::RateLimitSettings,
    error::AppError,
    metrics::{HOUSEKEEPING_INTERVAL, every},
    state::AppState,
};

/// One import writes up to a hundred links, so it has a budget of its own.
const IMPORT_BURST: u32 = 5;
const IMPORT_REFILL_SECONDS: u64 = 60;

/// Looking for a setup link asks the DNS provider, and a page with every domain pending
/// asks once for each.
const SETUP_BURST: u32 = 20;
const SETUP_REFILL_SECONDS: u64 = 5;

/// Every statistics read is a set of `ClickHouse` scans.
const STATS_BURST: u32 = 30;
const STATS_REFILL_SECONDS: u64 = 1;

/// Fails only on invalid rate-limit settings, which is a bootstrap problem, not
/// a request one — hence `anyhow` rather than `AppError`.
pub fn router(state: Arc<AppState>, limits: RateLimitSettings) -> anyhow::Result<Router> {
    // Not the library's extractors. `PeerIpKeyExtractor` sees only the proxy, one
    // bucket for everybody; `SmartIpKeyExtractor` takes the leftmost
    // X-Forwarded-For entry, which the caller writes. `ClientIp` counts
    // `proxy_hops` entries from the right, so that number has to match the
    // proxies actually in front of the service.
    let client = ClientIp {
        hops: state.proxy_hops,
    };

    // One limiter per call, each with its own task dropping the addresses whose
    // budget is full again: it keeps an entry for every address it has seen.
    let limit = |refill_seconds: u64, burst: u32, routes: &'static str| -> anyhow::Result<_> {
        let config = GovernorConfigBuilder::default()
            .period(Duration::from_secs(refill_seconds))
            .burst_size(burst)
            .key_extractor(client)
            .use_headers()
            .finish()
            .with_context(|| format!("invalid rate limit configuration for {routes}"))?;
        let limiter = config.limiter().clone();
        tokio::spawn(every(HOUSEKEEPING_INTERVAL, move || {
            limiter.retain_recent();
        }));

        Ok(GovernorLayer::new(Arc::new(config)))
    };

    let shorten_limit = limit(limits.shorten_per_second, limits.shorten_burst, "shorten")?;

    // A second, tighter limiter for the routes where one request is expensive.
    // Separate from the write limit on purpose: sharing would let a burst of
    // ordinary shortening exhaust the budget protecting the costly paths.
    //
    // Covers the routes that spend an Argon2 verification or take a credential —
    // login spends it even when the e-mail does not exist.
    let expensive_limit = limit(limits.login_per_second, limits.login_burst, "login")?;

    // Tighter than either of the above, because these are the only routes whose
    // cost lands on someone who did not make the request: each call puts a message
    // in a stranger's inbox and spends provider quota. Unlimited, "resend" and
    // "forgot my password" are a mail-bombing tool aimed at any address.
    let email_limit = limit(limits.email_per_second, limits.email_burst, "e-mail")?;

    let import_limit = limit(IMPORT_REFILL_SECONDS, IMPORT_BURST, "import")?;
    let setup_limit = limit(SETUP_REFILL_SECONDS, SETUP_BURST, "domain setup")?;
    let stats_limit = limit(STATS_REFILL_SECONDS, STATS_BURST, "statistics")?;

    Ok(Router::new()
        .route("/health", get(health::health))
        .route(
            "/v1/shorten",
            post(shorten::shorten).layer(shorten_limit.clone()),
        )
        // The e-mail limit, not the login one, and it is the tighter of the two.
        // Signup spends an Argon2 like login, but it also puts a message in an
        // inbox the caller chose — a confirmation link for a free address, a
        // warning for a taken one. Under the login limit it allowed twice what
        // the dedicated e-mail limit does, which made the cheapest mail-bombing
        // route the one route not counted as sending mail.
        .route(
            "/v1/signup",
            post(accounts::signup).layer(email_limit.clone()),
        )
        .route(
            "/v1/login",
            post(accounts::login).layer(expensive_limit.clone()),
        )
        // Spending a confirmation link. Under the expensive limit rather than the
        // e-mail one: it sends nothing, but it is a bearer credential being
        // guessed at if anyone tries.
        .route(
            "/v1/verify-email",
            post(accounts::verify_email).layer(expensive_limit.clone()),
        )
        // The two that put a message in somebody else's inbox.
        .route(
            "/v1/resend-verification",
            post(accounts::resend_verification).layer(email_limit.clone()),
        )
        .route(
            "/v1/forgot-password",
            post(accounts::forgot_password).layer(email_limit),
        )
        // Checked on open, spent on save — two steps, which is what keeps a reset
        // link alive between the click and the submit.
        // Limited like login, and it has to be: the POST spends an Argon2, and
        // `hash_concurrency` is 1. Unlimited, one valid reset link submitted in
        // parallel saturated the only hashing slot in the process and answered
        // 503 to every login and signup in flight.
        .route(
            "/v1/reset-password",
            get(accounts::check_reset_by_query)
                .post(accounts::reset_password)
                .layer(expensive_limit.clone()),
        )
        .route(
            "/v1/reset-password/check",
            post(accounts::check_reset).layer(expensive_limit.clone()),
        )
        .route("/v1/logout", post(accounts::logout))
        // "Sign out everywhere" — revokes every session the caller has, for after
        // a suspected compromise. Needs a valid session: you can only revoke your
        // own.
        .route("/v1/logout-all", post(accounts::logout_all))
        .route("/v1/me", get(accounts::me))
        .route("/v1/session", get(accounts::session_state))
        .route("/v1/urls", get(urls::list))
        // Batched deliberately: one request instead of one write per saved link,
        // so an import is not throttled into a half-finished state.
        //
        // Which is exactly why it needs its own ceiling. Requiring a session is
        // not a limit — an account is free, and one call can be a hundred writes.
        .route("/v1/urls/import", post(urls::import).layer(import_limit))
        // The aggregate dashboard: every one of the caller's links at once. A
        // literal segment, so it wins over `{code}` below and never resolves as a
        // shortcode.
        .route(
            "/v1/urls/overview",
            get(urls::overview).layer(stats_limit.clone()),
        )
        // Click analytics for one owned code. Under `/v1/urls/` so it never
        // collides with a shortcode, which lives at the root.
        .route("/v1/urls/{code}/stats", get(urls::stats).layer(stats_limit))
        // Named links only: a generated code is cached forever and never changes
        // meaning. Pointing a name elsewhere stores a URL, so it takes the same
        // limit as creating one.
        .route(
            "/v1/urls/{code}",
            patch(urls::retarget)
                .layer(shorten_limit)
                .delete(urls::remove),
        )
        // Under the expensive limit: connecting writes, and verifying makes a
        // request to a DNS resolver on behalf of the caller.
        .route(
            "/v1/domains",
            post(domains::connect)
                .layer(expensive_limit.clone())
                .get(domains::list),
        )
        .route(
            "/v1/domains/{host}/verify",
            post(domains::verify).layer(expensive_limit.clone()),
        )
        .route(
            "/v1/domains/{host}/setup",
            get(domains::setup).layer(setup_limit),
        )
        .route("/v1/domains/{host}", delete(domains::disconnect))
        // Credentials for clients that are not a browser tab — the extension.
        // Minting takes the expensive limit: it is cheap for the server but a
        // stolen session should not be able to mint twelve of them in a second.
        .route("/v1/tokens", post(tokens::create).layer(expensive_limit))
        .route("/v1/tokens", get(tokens::list))
        .route("/v1/tokens/{id}", delete(tokens::revoke))
        // The redirect sits at the root: `/{code}` is the product. Prefixing it
        // with `/v1/urls/` would spend 9 characters on a URL whose whole point is
        // being short. Literal routes win over the parameter, so `/health` and
        // `/v1/shorten` still match themselves.
        .route("/{code}", get(resolve::resolve))
        .layer(TraceLayer::new_for_http())
        // Outside the TraceLayer, so the measured span covers the same work the
        // trace describes, and after the routes, so `MatchedPath` is already in
        // the extensions — a layer added before them would only ever see
        // "unmatched".
        .layer(axum::middleware::from_fn(crate::metrics::track))
        .with_state(state))
}

fn shortcode(code_id: i64) -> Result<String, AppError> {
    let id = u64::try_from(code_id).map_err(|_| AppError::Internal("row id is negative"))?;
    codec::shortcode(id).ok_or(AppError::Internal("row id outside the shortcode domain"))
}

fn named_url(host: &str, alias: &str) -> String {
    format!("https://{host}/{alias}")
}

/// The row behind a public code. A malformed one answers like a missing one.
fn code_id(code: &str) -> Result<i64, AppError> {
    codec::resolve(code)
        .and_then(|id| i64::try_from(id).ok())
        .ok_or(AppError::NotFound)
}

mod accounts;
mod client_ip;
mod domains;
mod health;
mod resolve;
mod shorten;
mod tokens;
mod urls;
