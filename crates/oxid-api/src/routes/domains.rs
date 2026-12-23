//! The domains an account can put its own link names on.

use std::sync::Arc;

use axum::{
    Json,
    extract::{Path, State, rejection::JsonRejection},
    http::StatusCode,
};
use oxid_shared::{
    DomainRequest, DomainSetup, DomainSummary, MAX_DOMAINS, MAX_RESERVED_NAMES, is_valid_alias,
};
use sqlx::types::chrono::{DateTime, Utc};
use url::Host;

use crate::{
    auth::{Session, random_hex},
    domain_connect::zone_on_cloudflare,
    edge::EdgeError,
    error::{AppError, is_foreign_key_violation, is_unique_violation},
    repo::{self, Domain},
    state::AppState,
};

const TOKEN_BYTES: usize = 16;

/// Longest name DNS can carry.
const MAX_HOST_LEN: usize = 253;

const TXT_PREFIX: &str = "oxid-verify=";

/// The host part of a configured or received address: no scheme, no port.
pub(super) fn host_of(address: &str) -> &str {
    let host = address.split_once("://").map_or(address, |(_, rest)| rest);
    host.split([':', '/']).next().unwrap_or(host)
}

/// Whether `host` is the service's own domain or one under it.
pub(super) fn is_service_host(host: &str, base_url: &str) -> bool {
    let base = host_of(base_url);

    host.strip_suffix(base)
        .is_some_and(|prefix| prefix.is_empty() || prefix.ends_with('.'))
}

/// The canonical form of a host an account wants to connect.
///
/// `Host::parse` lowercases and converts international names to punycode, but it
/// lets through characters no domain can have, such as `&`. This value goes into
/// the resolver's URL, so they are refused here.
fn parse_host(raw: &str, base_url: &str) -> Result<String, AppError> {
    let Ok(Host::Domain(host)) = Host::parse(raw.trim()) else {
        return Err(AppError::InvalidInput("domain is not valid"));
    };

    let well_formed = host.len() <= MAX_HOST_LEN
        && host.contains('.')
        && host.split('.').all(|label| {
            !label.is_empty()
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        });
    if !well_formed {
        return Err(AppError::InvalidInput("domain is not valid"));
    }

    if is_service_host(&host, base_url) {
        return Err(AppError::InvalidInput("this domain belongs to the service"));
    }

    Ok(host)
}

fn summary(state: &AppState, domain: Domain) -> DomainSummary {
    DomainSummary {
        txt_name: txt_name(&domain.host),
        txt_value: txt_value(&domain.verification_token),
        host: domain.host,
        reserved_names: domain.reserved_names,
        verified_at: domain.verified_at.as_ref().map(DateTime::to_rfc3339),
        live: state.edge.is_some().then_some(domain.live),
    }
}

fn txt_name(host: &str) -> String {
    format!("_oxid.{host}")
}

fn txt_value(token: &str) -> String {
    format!("{TXT_PREFIX}{token}")
}

pub(super) async fn connect(
    State(state): State<Arc<AppState>>,
    session: Session,
    payload: Result<Json<DomainRequest>, JsonRejection>,
) -> Result<Json<DomainSummary>, AppError> {
    let Json(payload) = payload.map_err(|err| AppError::InvalidBody(err.body_text()))?;

    if !state.can_connect_domains(session.user_id) {
        return Err(AppError::InvalidInput(
            "custom domains are not open to this account",
        ));
    }

    let host = parse_host(&payload.host, &state.base_url)?;
    let reserved: Option<Vec<String>> = payload.reserved_names.map(|names| {
        names
            .iter()
            .map(|name| name.trim().to_ascii_lowercase())
            .collect()
    });
    if let Some(names) = &reserved
        && (names.len() > MAX_RESERVED_NAMES || !names.iter().all(|name| is_valid_alias(name)))
    {
        return Err(AppError::InvalidInput("reserved names are not valid"));
    }

    let existing = repo::list_domains(&state.db_pool, session.user_id).await?;
    if existing.len() >= MAX_DOMAINS && !existing.iter().any(|domain| domain.host == host) {
        return Err(AppError::InvalidInput("too many domains"));
    }

    let token = random_hex::<TOKEN_BYTES>()
        .map_err(|_| AppError::Internal("the system random source failed"))?;
    let domain = repo::upsert_domain(
        &state.db_pool,
        session.user_id,
        &host,
        &token,
        reserved.as_deref(),
    )
    .await?;

    Ok(Json(summary(&state, domain)))
}

pub(super) async fn list(
    State(state): State<Arc<AppState>>,
    session: Session,
) -> Result<Json<Vec<DomainSummary>>, AppError> {
    let domains = repo::list_domains(&state.db_pool, session.user_id).await?;

    Ok(Json(
        domains
            .into_iter()
            .map(|domain| summary(&state, domain))
            .collect(),
    ))
}

/// Looks for the TXT record, opens the domain at the edge once it is proved, and
/// answers with the domain as it stands afterwards.
///
/// "Not there yet" is a normal answer rather than an error: DNS takes minutes to
/// spread, and the caller retries. A live domain is checked again too: the edge drops
/// one that stops pointing here, and this is the way back.
pub(super) async fn verify(
    State(state): State<Arc<AppState>>,
    session: Session,
    Path(host): Path<String>,
) -> Result<Json<DomainSummary>, AppError> {
    let domain = repo::find_domain(&state.db_pool, session.user_id, &host)
        .await?
        .ok_or(AppError::NotFound)?;

    let domain = if domain.verified_at.is_some() {
        domain
    } else {
        prove(&state, domain).await?
    };
    let Some(edge) = state.edge.as_ref().filter(|_| domain.verified_at.is_some()) else {
        return Ok(Json(summary(&state, domain)));
    };

    let live = edge.open(&domain.host).await.map_err(|err| {
        if matches!(err, EdgeError::Crowded) {
            return AppError::DomainCrowded;
        }
        tracing::error!(%err, host = domain.host, "could not open the domain at the edge");
        AppError::Unavailable
    })?;
    repo::set_domain_live(&state.db_pool, domain.id, live).await?;

    Ok(Json(summary(&state, Domain { live, ..domain })))
}

/// The link that creates the domain's records at its DNS provider, where there is one.
pub(super) async fn setup(
    State(state): State<Arc<AppState>>,
    session: Session,
    Path(host): Path<String>,
) -> Result<Json<DomainSetup>, AppError> {
    let domain = repo::find_domain(&state.db_pool, session.user_id, &host)
        .await?
        .ok_or(AppError::NotFound)?;

    // A failure only takes the shortcut away: the records can still be created by hand.
    let url = setup_link(&state, &domain).await.unwrap_or_else(|err| {
        tracing::warn!(%err, host = domain.host, "could not build the DNS setup link");
        None
    });

    Ok(Json(DomainSetup { url }))
}

async fn setup_link(state: &AppState, domain: &Domain) -> anyhow::Result<Option<String>> {
    let Some(connect) = &state.domain_connect else {
        return Ok(None);
    };
    let Some(zone) = zone_on_cloudflare(&state.dns, &domain.host).await? else {
        return Ok(None);
    };

    connect
        .link(zone, &domain.host, &domain.verification_token)
        .await
}

/// The domain, marked as verified when its record is published.
async fn prove(state: &AppState, domain: Domain) -> Result<Domain, AppError> {
    let records = state
        .dns
        .txt(&txt_name(&domain.host))
        .await
        .unwrap_or_else(|err| {
            tracing::warn!(%err, host = domain.host, "could not read the TXT record");
            Vec::new()
        });
    let published: Vec<String> = records
        .iter()
        .filter_map(|record| record.strip_prefix(TXT_PREFIX))
        .map(str::to_owned)
        .collect();
    if !published.contains(&domain.verification_token) {
        return Ok(domain);
    }

    let verified_at: DateTime<Utc> = repo::verify_domain(&state.db_pool, &domain, &published)
        .await
        .map_err(|err| match err {
            // Disconnected while the resolver was being asked.
            sqlx::Error::RowNotFound => AppError::NotFound,
            err if is_unique_violation(&err) => AppError::DomainTaken,
            err => err.into(),
        })?;

    Ok(Domain {
        verified_at: Some(verified_at),
        ..domain
    })
}

pub(super) async fn disconnect(
    State(state): State<Arc<AppState>>,
    session: Session,
    Path(host): Path<String>,
) -> Result<StatusCode, AppError> {
    let held = repo::delete_domain(&state.db_pool, session.user_id, &host)
        .await
        .map_err(|err| {
            if is_foreign_key_violation(&err) {
                AppError::DomainInUse
            } else {
                err.into()
            }
        })?
        .ok_or(AppError::NotFound)?;

    // Only the holder's: a claim that was never proved, or was lost, shares the host
    // with whoever has it now.
    if held
        && let Some(edge) = &state.edge
        && let Err(err) = edge.close(&host).await
    {
        // Not the caller's problem: the domain is gone from the account. Left at the
        // edge it still counts towards its limit.
        tracing::error!(%err, host, "could not remove the domain from the edge");
    }

    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::{host_of, parse_host};

    const BASE: &str = "https://oxid.uk";

    #[test]
    fn a_host_is_stored_the_way_a_request_carries_it() {
        assert_eq!(
            parse_host(" Go.Example.COM ", BASE).unwrap(),
            "go.example.com"
        );
        assert_eq!(
            parse_host("ação.example", BASE).unwrap(),
            "xn--ao-siap.example"
        );
    }

    #[test]
    fn what_cannot_be_a_custom_domain_is_refused() {
        for raw in [
            "",
            "localhost",
            "10.0.0.1",
            "[::1]",
            "https://go.example.com",
            "go.example.com/path",
            "go.example.com:8080",
            "go..example.com",
            // Would add a parameter to the resolver's URL.
            "a&type=A.example.com",
            "oxid.uk",
            "go.oxid.uk",
        ] {
            assert!(parse_host(raw, BASE).is_err(), "{raw:?} was accepted");
        }
    }

    /// A suffix match without the dot would lock out everybody whose domain merely
    /// ends in the same letters.
    #[test]
    fn a_domain_that_only_ends_like_ours_is_fine() {
        assert!(parse_host("notoxid.uk", BASE).is_ok());
    }

    #[test]
    fn the_host_of_an_address_has_no_scheme_and_no_port() {
        assert_eq!(host_of("https://oxid.uk"), "oxid.uk");
        assert_eq!(host_of("http://127.0.0.1:3000/"), "127.0.0.1");
        assert_eq!(host_of("go.example.com:443"), "go.example.com");
    }
}
