use axum::{
    Json,
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use oxid_shared::{MAX_URL_LEN, PROBLEM_JSON, ProblemDetails};
use thiserror::Error;

/// Postgres `check_violation`. The only CHECK on `urls` is the length limit on
/// `long_url`, so hitting it means the client sent something too long — a 400,
/// not a 500.
///
/// The route rejects oversized URLs before they reach Postgres, so this path is
/// now the backstop rather than the usual one: it still fires for anything that
/// writes to the table without going through the handler.
const CHECK_VIOLATION: &str = "23514";

const UNIQUE_VIOLATION: &str = "23505";
const FOREIGN_KEY_VIOLATION: &str = "23503";

#[derive(Debug, Error)]
pub enum AppError {
    #[error("{0}")]
    InvalidUrl(&'static str),

    #[error("url exceeds the maximum length of {MAX_URL_LEN} characters")]
    UrlTooLong,

    #[error("malformed request body: {0}")]
    InvalidBody(String),

    #[error("shortcode not found")]
    NotFound,

    #[error("authentication required")]
    Unauthorized,

    /// Deliberately says nothing about which half was wrong. "No such account"
    /// and "wrong password" as separate answers turn the login form into an
    /// account enumerator.
    #[error("invalid email or password")]
    InvalidCredentials,

    /// Kept for the import path, which still answers it. The signup no longer
    /// can: telling a caller an address is taken is the enumeration oracle that
    /// e-mail confirmation exists to close.
    #[error("email is already registered")]
    EmailTaken,

    /// A one-time link that is expired, already spent, or never existed.
    ///
    /// One variant for all three on purpose. "Already used" and "never existed"
    /// as separate answers would let someone holding a stolen link learn whether
    /// it had been spent.
    #[error("this link is no longer valid")]
    InvalidToken,

    #[error("this name already points somewhere else on this domain")]
    AliasTaken,

    #[error("another account proved this domain and its TXT record is still published")]
    DomainTaken,

    #[error("this domain still has links: remove them first")]
    DomainInUse,

    #[error("too many addresses of this domain are connected: remove one first")]
    DomainCrowded,

    #[error("{0}")]
    InvalidInput(&'static str),

    /// No capacity for password hashing right now.
    ///
    /// Not a client error and not a bug: the work is bounded on purpose, and
    /// saying so beats queueing until something times out.
    #[error("no capacity to process credentials right now")]
    Overloaded,

    /// A store the answer depends on did not respond.
    ///
    /// Neither "signed out" nor "signed in" would be true, so the caller is told
    /// to try again. Whoever returns this logs the cause.
    #[error("a required store did not respond")]
    Unavailable,

    #[error(transparent)]
    Database(#[from] sqlx::Error),

    #[error("{0}")]
    Internal(&'static str),
}

impl AppError {
    fn status(&self) -> StatusCode {
        match self {
            Self::InvalidUrl(_)
            | Self::InvalidBody(_)
            | Self::UrlTooLong
            | Self::InvalidInput(_)
            | Self::InvalidToken => StatusCode::BAD_REQUEST,
            Self::NotFound => StatusCode::NOT_FOUND,
            // 401 for both: no session and bad credentials are the same answer
            // to the client, and 403 would imply the caller is known.
            Self::Unauthorized | Self::InvalidCredentials => StatusCode::UNAUTHORIZED,
            Self::EmailTaken
            | Self::AliasTaken
            | Self::DomainTaken
            | Self::DomainInUse
            | Self::DomainCrowded => StatusCode::CONFLICT,
            Self::Overloaded | Self::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
            Self::Database(err) if is_check_violation(err) => StatusCode::BAD_REQUEST,
            // 503, so a caller can tell "the link does not exist" from "nobody
            // could look it up".
            Self::Database(err) if is_unreachable(err) => StatusCode::SERVICE_UNAVAILABLE,
            Self::Database(_) | Self::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    /// Absolute URI, not relative. A relative reference resolves against the
    /// request URL, so the same failure would carry a different identifier per
    /// environment and clients matching on `type` would break when the host
    /// changes. These are stable identifiers, not links that must resolve.
    fn kind(&self) -> &'static str {
        match self {
            Self::InvalidUrl(_) => "https://oxid.uk/problems/invalid-url",
            Self::InvalidBody(_) => "https://oxid.uk/problems/invalid-body",
            Self::NotFound => "https://oxid.uk/problems/not-found",
            // Same identifier whether the length was caught in the handler or by
            // the database: from the client's side it is one failure, and the
            // `type` is what clients match on.
            Self::UrlTooLong => "https://oxid.uk/problems/url-too-long",
            Self::Unauthorized => "https://oxid.uk/problems/unauthorized",
            // One identifier for both halves of a failed login, so a client
            // cannot tell them apart by matching on `type` either.
            Self::InvalidCredentials => "https://oxid.uk/problems/invalid-credentials",
            Self::EmailTaken => "https://oxid.uk/problems/email-taken",
            Self::InvalidToken => "https://oxid.uk/problems/invalid-token",
            Self::AliasTaken => "https://oxid.uk/problems/alias-taken",
            Self::DomainTaken => "https://oxid.uk/problems/domain-taken",
            Self::DomainInUse => "https://oxid.uk/problems/domain-in-use",
            Self::DomainCrowded => "https://oxid.uk/problems/domain-crowded",
            Self::Overloaded => "https://oxid.uk/problems/overloaded",
            Self::Unavailable => "https://oxid.uk/problems/unavailable",
            Self::InvalidInput(_) => "https://oxid.uk/problems/invalid-input",
            Self::Database(err) if is_check_violation(err) => {
                "https://oxid.uk/problems/url-too-long"
            }
            Self::Database(err) if is_unreachable(err) => "https://oxid.uk/problems/unavailable",
            Self::Database(_) | Self::Internal(_) => "https://oxid.uk/problems/internal",
        }
    }

    /// Stable across occurrences — clients may match on it.
    fn title(&self) -> &'static str {
        match self {
            Self::InvalidUrl(_) => "Invalid URL",
            Self::InvalidBody(_) => "Invalid request body",
            Self::NotFound => "Shortcode not found",
            Self::UrlTooLong => "URL too long",
            Self::Unauthorized => "Authentication required",
            // Same title for both halves of a failed login. A client matching on
            // `title` must not be able to tell "no such account" from "wrong
            // password" either.
            Self::InvalidCredentials => "Invalid credentials",
            Self::EmailTaken => "Email already registered",
            Self::InvalidToken => "Link no longer valid",
            Self::AliasTaken => "Name already taken",
            Self::DomainTaken => "Domain already connected",
            Self::DomainInUse => "Domain in use",
            Self::DomainCrowded => "Too many addresses of one domain",
            Self::Overloaded => "Temporarily overloaded",
            Self::Unavailable => "Temporarily unavailable",
            Self::InvalidInput(_) => "Invalid input",
            Self::Database(err) if is_check_violation(err) => "URL too long",
            Self::Database(err) if is_unreachable(err) => "Temporarily unavailable",
            Self::Database(_) | Self::Internal(_) => "Internal error",
        }
    }

    /// What the client is allowed to see. Never the `sqlx::Error` itself: it
    /// carries table, column and constraint names — a map of the schema handed
    /// to whoever probes the API.
    fn detail(&self) -> String {
        match self {
            Self::InvalidUrl(msg) | Self::Internal(msg) | Self::InvalidInput(msg) => {
                (*msg).to_owned()
            }
            Self::InvalidBody(msg) => msg.clone(),
            Self::NotFound => "no url is registered under this shortcode".to_owned(),
            Self::Unauthorized => "sign in to use this endpoint".to_owned(),
            // Says nothing about which half failed, on purpose.
            Self::InvalidCredentials => "invalid email or password".to_owned(),
            Self::EmailTaken => "an account with this email already exists".to_owned(),
            Self::InvalidToken => {
                "this link has expired or was already used — ask for a new one".to_owned()
            }
            Self::Overloaded | Self::Unavailable => "try again in a moment".to_owned(),
            // Both spellings of the same failure quote `MAX_URL_LEN`, so the
            // number in the message cannot drift away from the number enforced.
            Self::UrlTooLong
            | Self::AliasTaken
            | Self::DomainTaken
            | Self::DomainInUse
            | Self::DomainCrowded => self.to_string(),
            Self::Database(err) if is_check_violation(err) => {
                format!("url exceeds the maximum length of {MAX_URL_LEN} characters")
            }
            Self::Database(_) => "the request could not be completed".to_owned(),
        }
    }
}

fn has_code(err: &sqlx::Error, expected: &str) -> bool {
    err.as_database_error()
        .and_then(sqlx::error::DatabaseError::code)
        .is_some_and(|code| code == expected)
}

fn is_check_violation(err: &sqlx::Error) -> bool {
    has_code(err, CHECK_VIOLATION)
}

pub fn is_unique_violation(err: &sqlx::Error) -> bool {
    has_code(err, UNIQUE_VIOLATION)
}

pub fn is_foreign_key_violation(err: &sqlx::Error) -> bool {
    has_code(err, FOREIGN_KEY_VIOLATION)
}

/// Postgres never answered, as opposed to answering with an error.
const fn is_unreachable(err: &sqlx::Error) -> bool {
    matches!(
        err,
        sqlx::Error::PoolTimedOut | sqlx::Error::PoolClosed | sqlx::Error::Io(_)
    )
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let status = self.status();

        // Logged and returned messages are deliberately different: the log gets
        // the full error, the client gets the sanitized version.
        if matches!(self, Self::Database(_) | Self::Internal(_)) && status.is_server_error() {
            tracing::error!(error = ?self, "request failed");
        } else {
            tracing::debug!(error = %self, %status, "request rejected");
        }

        let problem =
            ProblemDetails::new(self.kind(), self.title(), status.as_u16(), self.detail());
        let mut response = (status, Json(problem)).into_response();

        // RFC 9457 requires this media type; `Json` would set `application/json`.
        response
            .headers_mut()
            .insert(header::CONTENT_TYPE, HeaderValue::from_static(PROBLEM_JSON));

        // Turns "try again" from advice into something a client can act on
        // without guessing an interval — and without hammering while it waits.
        if status == StatusCode::SERVICE_UNAVAILABLE {
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from_static("2"));
        }

        response
    }
}
