use std::sync::Arc;

use axum::{
    Json,
    extract::{State, rejection::JsonRejection},
};
use oxid_shared::{MAX_URL_LEN, ShortenRequest, ShortenResponse, is_valid_alias};
use url::Url;

use super::{named_url, shortcode};
use crate::{
    auth::MaybeSession,
    error::{AppError, is_foreign_key_violation},
    repo::{self, NameTarget},
    state::AppState,
};

/// Parsing alone is not enough: `javascript:alert(1)` and `file:///etc/passwd`
/// are syntactically valid URLs. Without pinning the scheme, the shortener
/// becomes an XSS vector wearing a trusted domain.
const ALLOWED_SCHEMES: [&str; 2] = ["http", "https"];

/// Names no custom domain can use: both are routes of this service.
const RESERVED_NAMES: [&str; 2] = ["v1", "health"];

/// The one gate every destination goes through before it is stored.
pub(super) fn validate(raw: &str) -> Result<Url, AppError> {
    let url = Url::parse(raw).map_err(|_| AppError::InvalidUrl("could not parse url"))?;

    if !ALLOWED_SCHEMES.contains(&url.scheme()) {
        return Err(AppError::InvalidUrl(
            "only http and https urls are accepted",
        ));
    }

    if !url.has_host() {
        return Err(AppError::InvalidUrl("url must have a host"));
    }

    // Measured after parsing, because normalization can lengthen the string —
    // `as_str` is what actually gets stored, so it is what has to fit.
    //
    // The database keeps the same CHECK, and this does not make it redundant:
    // without this the only way to learn a URL is too long is to send it to
    // Postgres and be refused, spending one of eight pooled connections to say
    // no. Rejecting here also keeps the message and the limit reading from one
    // constant instead of drifting apart.
    if url.as_str().len() > MAX_URL_LEN {
        return Err(AppError::UrlTooLong);
    }

    Ok(url)
}

pub(super) async fn shorten(
    State(state): State<Arc<AppState>>,
    // `MaybeSession`, never `Session`: shortening without an account is the
    // default path and stays that way. The session only decides who the code
    // belongs to.
    MaybeSession(owner_id): MaybeSession,
    payload: Result<Json<ShortenRequest>, JsonRejection>,
) -> Result<Json<ShortenResponse>, AppError> {
    // Taking the rejection as a value, instead of letting the extractor answer on
    // its own, keeps every error in the `ErrorResponse` shape the front end
    // expects — axum's built-in rejection replies in plain text.
    let Json(payload) = payload.map_err(|err| AppError::InvalidBody(err.body_text()))?;

    let url = validate(&payload.url)?;
    // `as_str` yields the WHATWG-normalized form, so `https://a.com` and
    // `https://a.com/` hash to one row instead of two.
    let long_url = url.as_str();

    let response = match (&payload.domain, &payload.alias) {
        (None, None) => generated(&state, long_url, owner_id).await?,
        (Some(domain), Some(alias)) => named(&state, long_url, owner_id, domain, alias).await?,
        _ => return Err(AppError::InvalidInput("domain and alias go together")),
    };

    Ok(Json(response))
}

/// A link with a generated code, on the service's own domain.
async fn generated(
    state: &AppState,
    long_url: &str,
    owner_id: Option<i64>,
) -> Result<ShortenResponse, AppError> {
    // Two steps, no transaction. If the first commits and the second fails, the
    // leftover is a URL with no code — invisible, harmless, and reused by the
    // next attempt. A transaction would cost more on the write path to prevent
    // litter that costs nothing.
    let url_id = repo::upsert_url(&state.db_pool, long_url).await?;
    let code_id = repo::upsert_code(&state.db_pool, url_id, owner_id).await?;
    let code = shortcode(code_id)?;

    // Populate on write, not only on read miss: whoever just created the link is
    // about to click it, so this turns a guaranteed miss into a hit. The cached
    // value carries whether the code has an owner, so the redirect decides 301
    // vs 302 without a database hit.
    state
        .cache
        .set_url(&code, long_url, owner_id.is_some())
        .await;

    let short_url = format!("{}/{code}", state.base_url.trim_end_matches('/'));

    Ok(ShortenResponse {
        code,
        short_url,
        long_url: long_url.to_owned(),
    })
}

/// A link with a chosen name, on a domain the account has proved.
async fn named(
    state: &AppState,
    long_url: &str,
    owner_id: Option<i64>,
    domain: &str,
    alias: &str,
) -> Result<ShortenResponse, AppError> {
    let owner_id = owner_id.ok_or(AppError::Unauthorized)?;

    // One answer for missing, somebody else's and unverified, so this cannot be
    // used to learn which domains are connected.
    let domain = repo::find_domain(&state.db_pool, owner_id, domain)
        .await?
        .filter(|domain| domain.verified_at.is_some())
        .ok_or(AppError::NotFound)?;

    if !is_valid_alias(alias) {
        return Err(AppError::InvalidInput("name is not valid"));
    }
    if RESERVED_NAMES.contains(&alias) || domain.reserved_names.iter().any(|name| name == alias) {
        return Err(AppError::AliasTaken);
    }

    let url_id = repo::upsert_url(&state.db_pool, long_url).await?;
    let code_id = repo::claim_alias(&state.db_pool, owner_id, url_id, domain.id, alias)
        .await
        .map_err(|err| {
            // Disconnected since it was read above.
            if is_foreign_key_violation(&err) {
                AppError::NotFound
            } else {
                err.into()
            }
        })?
        .ok_or(AppError::AliasTaken)?;
    let code = shortcode(code_id)?;

    let target = NameTarget {
        code_id,
        long_url: long_url.to_owned(),
    };
    state.cache.set_name(&domain.host, alias, &target).await;

    Ok(ShortenResponse {
        code,
        short_url: named_url(&domain.host, alias),
        long_url: target.long_url,
    })
}
