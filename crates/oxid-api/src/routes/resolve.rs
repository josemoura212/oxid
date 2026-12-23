use std::{hash::Hasher, net::IpAddr, num::NonZeroUsize, sync::Arc};

use axum::{
    extract::{Path, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use sqlx::types::chrono::Utc;

use super::{
    client_ip::forwarded_ip,
    domains::{host_of, is_service_host},
};
use crate::{
    analytics::{self, ClickEvent},
    cache::Cached,
    error::AppError,
    repo::{self, NameLookup},
    state::AppState,
};

/// A malformed code answers 404, not 400. Answering 400 for bad syntax and 404
/// for well-formed-but-missing would leak the shortcode format to anyone probing
/// the endpoint with a handful of requests.
pub(super) async fn resolve(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(code): Path<String>,
) -> Result<Response, AppError> {
    if let Some(host) = custom_host(&headers, &state.base_url) {
        // Postgres refuses a NUL in a parameter, which would surface as a 500.
        if code.contains('\0') {
            return Err(AppError::NotFound);
        }
        if let Some(response) = resolve_name(&state, &host, &code, &headers).await? {
            return Ok(response);
        }
    }

    // Before the cache: anything that is not a canonical code names nothing, and
    // must not earn a negative entry.
    let id = super::code_id(&code)?;

    // Cache before the database: a scanner walking random codes should cost one
    // Redis round trip, not a database query each.
    match state.cache.get(&code).await {
        Some(Cached::Url { long_url, owned }) => {
            return finish(&state, id, &long_url, owned, &headers);
        }
        Some(Cached::Missing) => return Err(AppError::NotFound),
        None => {}
    }

    let Some(resolved) = repo::resolve_code(&state.db_pool, id).await? else {
        // Cache the absence too, otherwise every request for a nonexistent code
        // reaches Postgres — a free denial-of-service vector.
        state.cache.set_missing(&code).await;
        return Err(AppError::NotFound);
    };

    state
        .cache
        .set_url(&code, &resolved.long_url, resolved.owned)
        .await;

    finish(&state, id, &resolved.long_url, resolved.owned, &headers)
}

/// The request's host when it could be somebody's own domain: a dotted name that
/// is neither an IP address nor the service's.
fn custom_host(headers: &HeaderMap, base_url: &str) -> Option<String> {
    let raw = headers.get(header::HOST)?.to_str().ok()?;
    // A trailing dot spells the same domain, and would otherwise be answered
    // with generated codes.
    let host = host_of(raw).trim_end_matches('.').to_ascii_lowercase();
    let custom =
        host.contains('.') && host.parse::<IpAddr>().is_err() && !is_service_host(&host, base_url);

    custom.then_some(host)
}

/// A name on a custom domain. `None` when nobody has proved this host is theirs,
/// and the request is then answered like any other.
async fn resolve_name(
    state: &AppState,
    host: &str,
    alias: &str,
    headers: &HeaderMap,
) -> Result<Option<Response>, AppError> {
    let target = if let Some(target) = state.cache.get_name(host, alias).await {
        target
    } else {
        match repo::resolve_alias(&state.db_pool, host, alias).await? {
            NameLookup::NotCustom => return Ok(None),
            // Not cached: a name created a moment later has to work at once.
            NameLookup::Unknown => return Err(AppError::NotFound),
            NameLookup::Found(target) => {
                state.cache.fill_name(host, alias, &target).await;
                target
            }
        }
    };

    // Always a 302: the destination can change, and every named link has an
    // owner whose clicks are counted.
    let response = redirect(StatusCode::FOUND, &target.long_url)?;
    record_click(state, target.code_id, headers);

    Ok(Some(response))
}

/// Emits the click when the code has an owner, then redirects.
///
/// The 301/302 split is the whole reason analytics can exist: a 301 is cached by
/// the browser, so the second click never reaches the server and cannot be
/// counted. Only an owned code becomes a 302 — the one that has a dashboard to
/// feed. Anonymous codes stay 301 and cacheable, which is the path the load tests
/// measure.
fn finish(
    state: &AppState,
    code_id: i64,
    long_url: &str,
    owned: bool,
    headers: &HeaderMap,
) -> Result<Response, AppError> {
    if !owned {
        // 301, not `Redirect::permanent` — that emits 308, which preserves the
        // method. Only GET reaches this route, and 301 is what shorteners have
        // always used, so caches and old clients handle it best.
        return redirect(StatusCode::MOVED_PERMANENTLY, long_url);
    }

    // 302, so the browser does not cache it and each click reaches the server to
    // be counted. The cost — a request per click instead of one then silence — is
    // the point of counting.
    let response = redirect(StatusCode::FOUND, long_url)?;
    record_click(state, code_id, headers);

    Ok(response)
}

fn redirect(status: StatusCode, long_url: &str) -> Result<Response, AppError> {
    let location = HeaderValue::from_str(long_url)
        .map_err(|_| AppError::Internal("stored url is not a valid header value"))?;

    Ok((status, [(header::LOCATION, location)]).into_response())
}

fn record_click(state: &AppState, code_id: i64, headers: &HeaderMap) {
    // Substring scans over one header, and only for links that have a dashboard
    // to feed. The work happens before `emit`, which is a `try_send` — so a
    // saturated queue drops an event that was already built, rather than the
    // redirect paying to build one it then throws away. That is the right way
    // round: the cost is bounded and small, and moving it into the worker would
    // mean shipping the raw headers through the channel.
    let agent = analytics::agent(user_agent(headers));

    state.clicks_tx.emit(ClickEvent {
        created_at: Utc::now(),
        code_id,
        country: analytics::country(headers),
        device: agent.device.to_owned(),
        os: agent.os.to_owned(),
        browser: agent.browser.to_owned(),
        referer_host: analytics::referer_host(headers),
        lang: analytics::lang(headers),
        is_bot: agent.is_bot,
        visitor_hash: visitor_hash(headers, state.proxy_hops),
    });
}

/// The raw `User-Agent`, empty when absent or not valid UTF-8.
///
/// Read once per click and used twice — the visitor hash folds it in, and the
/// enrichment classifies it — so it is a function rather than two lookups that
/// could drift apart on what "absent" means.
fn user_agent(headers: &HeaderMap) -> &str {
    headers
        .get(header::USER_AGENT)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
}

/// A per-visitor, per-day identifier that stores nobody's address.
///
/// `hash(ip + user-agent + day)`. The day is the salt: it rotates the hash every
/// midnight, so the same person is a different value tomorrow and cannot be
/// followed across days. The raw address is never stored, only this fold of it.
///
/// `DefaultHasher` has fixed keys, so the value is stable across requests and
/// restarts — which is what lets `uniq()` count one visitor as one. It is not a
/// cryptographic secret; a keyed daily salt is a later refinement.
fn visitor_hash(headers: &HeaderMap, proxy_hops: NonZeroUsize) -> u64 {
    // Behind the CDN this is right only while Traefik trusts Cloudflare's ranges:
    // without that the CDN's entry is lost and what is left is a per-request edge
    // address, which counts one visitor per click. See `docs/infra/cluster.md`.
    let ip = forwarded_ip(headers, proxy_hops)
        .map(|ip| ip.to_string())
        .unwrap_or_default();
    let user_agent = user_agent(headers);
    let day = Utc::now().format("%Y-%m-%d").to_string();

    // `write` the bytes with a separator between, rather than `Hash::hash` each
    // field: the separator stops "ab"+"c" from colliding with "a"+"bc", and
    // reading `.as_bytes()` is a use clippy recognizes where `.hash()` was not.
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    hasher.write(ip.as_bytes());
    hasher.write(b"\0");
    hasher.write(user_agent.as_bytes());
    hasher.write(b"\0");
    hasher.write(day.as_bytes());
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroUsize;

    use axum::http::{HeaderMap, HeaderValue, header};

    use super::{custom_host, visitor_hash};

    fn hash(forwarded_for: &'static str) -> u64 {
        let mut headers = HeaderMap::new();
        headers.insert("x-forwarded-for", HeaderValue::from_static(forwarded_for));
        visitor_hash(&headers, NonZeroUsize::new(2).unwrap())
    }

    fn custom(host: &'static str) -> Option<String> {
        let mut headers = HeaderMap::new();
        headers.insert(header::HOST, HeaderValue::from_static(host));
        custom_host(&headers, "https://oxid.uk")
    }

    #[test]
    fn a_visitor_is_the_address_the_outermost_proxy_saw() {
        assert_eq!(
            hash("192.0.2.1, 203.0.113.7, 198.51.100.1"),
            hash("192.0.2.2, 203.0.113.7, 198.51.100.2")
        );
        assert_ne!(
            hash("203.0.113.7, 198.51.100.1"),
            hash("203.0.113.8, 198.51.100.1")
        );
    }

    #[test]
    fn an_ipv6_visitor_is_the_whole_address() {
        assert_ne!(
            hash("2001:db8::1, 198.51.100.1"),
            hash("2001:db8::2, 198.51.100.1")
        );
    }

    #[test]
    fn a_host_is_compared_without_port_case_or_trailing_dot() {
        assert_eq!(
            custom("Go.Example.COM.:443").as_deref(),
            Some("go.example.com")
        );
    }

    #[test]
    fn our_own_hosts_addresses_and_bare_names_are_not_custom() {
        for host in [
            "oxid.uk",
            "OXID.UK:443",
            "oxid.uk.",
            "www.oxid.uk",
            "10.0.0.1:3000",
            "[::1]:3000",
            "localhost:3000",
        ] {
            assert_eq!(custom(host), None, "{host}");
        }
    }
}
