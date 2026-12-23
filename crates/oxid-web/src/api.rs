//! Every call this front end makes.
//!
//! Paths are relative on purpose: trunk proxies them in development, and in
//! production Traefik routes `/v1` to the API on the same origin the page came
//! from. No base URL to configure, and no CORS.
//!
//! The session cookie rides along for free, for the same reason — same origin.
//! Nothing here touches the cookie, and nothing can: it is `HttpOnly`.

use std::fmt;

use gloo_net::http::{Request, Response};
use leptos::logging;
use oxid_shared::{
    AccountResponse, ApiTokenSummary, ClickStats, CreateTokenRequest, CreatedToken,
    CredentialsRequest, DomainRequest, DomainSetup, DomainSummary, EmailRequest, ImportRequest,
    ImportResponse, LinkPage, OverviewStats, OwnedLink, ProblemDetails, ResetPasswordRequest,
    ShortenRequest, ShortenResponse, SignupResponse, TokenRequest, UpdateLinkRequest,
};
use serde::{Serialize, de::DeserializeOwned};

const TOO_MANY_REQUESTS: u16 = 429;

/// Why a call failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// No answer at all: offline, or the server is down.
    Unreachable,
    /// Over the request limit.
    TooMany,
    /// The server's own words. `kind` is stable and is what
    /// [`Locale::failure`](crate::i18n::Locale::failure) matches on.
    Refused { kind: String, message: String },
}

impl Failure {
    /// The session ended somewhere else, so what is on screen is stale.
    pub fn is_signed_out(&self) -> bool {
        matches!(self, Self::Refused { kind, .. } if kind.ends_with("/unauthorized"))
    }

    /// What the call was about does not exist, or is not this account's.
    pub fn is_missing(&self) -> bool {
        matches!(self, Self::Refused { kind, .. } if kind.ends_with("/not-found"))
    }

    fn unexpected(error: &gloo_net::Error) -> Self {
        Self::Refused {
            kind: String::new(),
            message: error.to_string(),
        }
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreachable => f.write_str("the server did not answer"),
            Self::TooMany => f.write_str("too many requests"),
            Self::Refused { message, .. } => f.write_str(message),
        }
    }
}

async fn send(request: Result<Request, gloo_net::Error>) -> Result<Response, Failure> {
    let response = request
        .map_err(|error| Failure::unexpected(&error))?
        .send()
        .await
        .map_err(|error| {
            logging::warn!("request failed: {error}");
            Failure::Unreachable
        })?;

    if response.ok() {
        Ok(response)
    } else {
        Err(refusal(response).await)
    }
}

/// The body may not be JSON: the rate limiter answers plain text and axum's own 404
/// is empty.
async fn refusal(response: Response) -> Failure {
    let status = response.status();
    if status == TOO_MANY_REQUESTS {
        return Failure::TooMany;
    }
    let status_text = response.status_text();

    response.json::<ProblemDetails>().await.map_or_else(
        |_| Failure::Refused {
            // A proxy in the way answers its own page for a server that is down.
            kind: if status >= 500 {
                "unavailable".to_owned()
            } else {
                String::new()
            },
            message: format!("{status} {status_text}"),
        },
        |problem| Failure::Refused {
            message: problem.message().to_owned(),
            kind: problem.kind,
        },
    )
}

async fn read<T: DeserializeOwned>(response: Response) -> Result<T, Failure> {
    response
        .json::<T>()
        .await
        .map_err(|error| Failure::unexpected(&error))
}

async fn post<B: Serialize, T: DeserializeOwned>(path: &str, body: &B) -> Result<T, Failure> {
    read(send(Request::post(path).json(body)).await?).await
}

async fn post_empty<B: Serialize>(path: &str, body: &B) -> Result<(), Failure> {
    send(Request::post(path).json(body)).await.map(|_| ())
}

/// Already gone counts as removed.
async fn delete(path: &str) -> Result<(), Failure> {
    match send(Request::delete(path).build()).await {
        Err(failure) if !failure.is_missing() => Err(failure),
        Ok(_) | Err(_) => Ok(()),
    }
}

async fn get<T: DeserializeOwned>(path: &str) -> Result<T, Failure> {
    read(send(Request::get(path).build()).await?).await
}

pub async fn shorten(request: ShortenRequest) -> Result<ShortenResponse, Failure> {
    post("/v1/shorten", &request).await
}

/// Creates an account and asks the server to mail a confirmation link.
///
/// Does **not** sign anyone in, and answers the same thing whether or not the
/// address was already registered — see `SignupResponse`. The front end must not
/// try to be more informative than this: reporting "that address is taken" would
/// hand back the enumeration oracle the server just gave up.
pub async fn signup(email: String, password: String) -> Result<SignupResponse, Failure> {
    post("/v1/signup", &CredentialsRequest { email, password }).await
}

/// Spends a confirmation link.
pub async fn verify_email(token: String) -> Result<(), Failure> {
    post_empty("/v1/verify-email", &TokenRequest { token }).await
}

/// Asks for another confirmation link. Always succeeds, even for an address with
/// no account.
pub async fn resend_verification(email: String) -> Result<(), Failure> {
    post_empty("/v1/resend-verification", &EmailRequest { email }).await
}

/// Starts a password reset. Always succeeds, for the same reason.
pub async fn forgot_password(email: String) -> Result<(), Failure> {
    post_empty("/v1/forgot-password", &EmailRequest { email }).await
}

/// Does not spend the link, so the token goes in the body: a URL lands in access logs.
pub async fn check_reset(token: String) -> Result<(), Failure> {
    post_empty("/v1/reset-password/check", &TokenRequest { token }).await
}

/// Spends the link and sets the password. Every session ends, including any this
/// browser held.
pub async fn reset_password(token: String, password: String) -> Result<(), Failure> {
    post_empty(
        "/v1/reset-password",
        &ResetPasswordRequest { token, password },
    )
    .await
}

pub async fn login(email: String, password: String) -> Result<AccountResponse, Failure> {
    post("/v1/login", &CredentialsRequest { email, password }).await
}

/// A failure must reach the person: on a shared computer the session is still valid.
pub async fn logout() -> Result<(), Failure> {
    post_empty("/v1/logout", &()).await
}

/// Ends every session of the account.
pub async fn logout_all() -> Result<(), Failure> {
    post_empty("/v1/logout-all", &()).await
}

/// Who is signed in, or nobody.
///
/// Separate from `/v1/me` so first paint does not have to treat a 401 as an
/// error worth showing to someone who simply never logged in.
pub async fn session() -> Result<Option<i64>, Failure> {
    get("/v1/session").await
}

pub async fn me() -> Result<AccountResponse, Failure> {
    get("/v1/me").await
}

pub async fn owned_links(cursor: Option<&str>) -> Result<LinkPage, Failure> {
    match cursor {
        // The cursor is opaque and server-produced: `<rfc3339>|<code>`. An RFC
        // 3339 UTC timestamp ends in `+00:00`, and a raw `+` in a query string
        // decodes back to a space — so without encoding, `parse_cursor` on the
        // server sees a broken timestamp and every page after the first is a
        // 400. `encodeURIComponent` is the browser's own encoder; a hand-rolled
        // one would need updating the day the cursor format changes.
        Some(cursor) => {
            let encoded = String::from(js_sys::encode_uri_component(cursor));
            get(&format!("/v1/urls?cursor={encoded}")).await
        }
        None => get("/v1/urls").await,
    }
}

/// Brings the browser's saved links into the account.
///
/// One call for the whole list, not one per link: the write limit would throttle
/// a replay of twenty and fail one of fifty partway, which leaves an import that
/// half happened.
pub async fn import(urls: Vec<String>) -> Result<ImportResponse, Failure> {
    post("/v1/urls/import", &ImportRequest { urls }).await
}

/// Click analytics for one of the account's codes, over the last `days`.
pub async fn link_stats(code: &str, days: u32) -> Result<ClickStats, Failure> {
    get(&format!("/v1/urls/{code}/stats?days={days}")).await
}

/// Every one of the account's links on one axis, over the last `days`. The
/// aggregate counterpart to [`link_stats`].
pub async fn overview(days: u32) -> Result<OverviewStats, Failure> {
    get(&format!("/v1/urls/overview?days={days}")).await
}

/// The account's API tokens. Never carries a secret — the server only has digests.
pub async fn list_tokens() -> Result<Vec<ApiTokenSummary>, Failure> {
    get("/v1/tokens").await
}

/// Mints a token. The response is the one and only time the secret exists
/// outside the caller's hands, which is why it is returned rather than stored.
pub async fn create_token(name: String) -> Result<CreatedToken, Failure> {
    post("/v1/tokens", &CreateTokenRequest { name }).await
}

/// Revokes a token. Answers 204 with no body, so there is nothing to read — but
/// the status is checked, because telling someone a leaked credential is dead
/// when it is not is the worst possible lie here.
pub async fn revoke_token(id: i64) -> Result<(), Failure> {
    delete(&format!("/v1/tokens/{id}")).await
}

/// The account's domains, verified or not.
pub async fn domains() -> Result<Vec<DomainSummary>, Failure> {
    get("/v1/domains").await
}

/// Connects a domain. The answer carries the TXT record that proves who owns it.
pub async fn connect_domain(request: DomainRequest) -> Result<DomainSummary, Failure> {
    post("/v1/domains", &request).await
}

/// Looks for the TXT record now. A record that is not there yet is a normal answer,
/// with `verified_at` still absent.
pub async fn verify_domain(host: &str) -> Result<DomainSummary, Failure> {
    post(&format!("/v1/domains/{host}/verify"), &()).await
}

/// The page at the DNS provider that creates the records of a domain, if it has one.
pub async fn domain_setup(host: &str) -> Result<DomainSetup, Failure> {
    get(&format!("/v1/domains/{host}/setup")).await
}

pub async fn remove_domain(host: &str) -> Result<(), Failure> {
    delete(&format!("/v1/domains/{host}")).await
}

/// Points a named link somewhere else. The answer is the link as it is now.
pub async fn retarget(code: &str, url: String) -> Result<OwnedLink, Failure> {
    let request = Request::patch(&format!("/v1/urls/{code}")).json(&UpdateLinkRequest { url });

    read(send(request).await?).await
}

/// Removes a named link. Its name is free to be used again.
pub async fn remove_link(code: &str) -> Result<(), Failure> {
    delete(&format!("/v1/urls/{code}")).await
}
