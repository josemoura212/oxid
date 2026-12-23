//! The CDN in front of the service, which only answers for a customer's domain once
//! the domain is registered there: Cloudflare for `SaaS`, custom hostnames.

use oxid_shared::MAX_DOMAINS;
use secrecy::{ExposeSecret, SecretString};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::types::chrono::{DateTime, Utc};
use thiserror::Error;

use crate::{configuration::EdgeSettings, http};

pub const CLOUDFLARE: &str = "https://api.cloudflare.com/client/v4";

/// What the plan includes. Every host past this one is billed monthly.
const MAX_HOSTS: u64 = 100;

/// How long a host may stay unopened before another domain can have its place.
const SETUP_DAYS: i64 = 7;

#[derive(Debug, Error)]
pub enum EdgeError {
    #[error(transparent)]
    Http(#[from] reqwest::Error),

    #[error("{0}")]
    Refused(String),

    #[error("the edge already holds {MAX_HOSTS} domains")]
    Full,

    #[error("the edge already holds {MAX_DOMAINS} hosts of this site")]
    Crowded,
}

#[derive(Clone)]
pub struct Edge {
    http: reqwest::Client,
    hosts_url: String,
    api_token: SecretString,
    origin: String,
}

/// Hand-written so the token cannot reach a log through a derived `Debug`.
impl std::fmt::Debug for Edge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Edge")
            .field("hosts_url", &self.hosts_url)
            .field("origin", &self.origin)
            .finish_non_exhaustive()
    }
}

#[derive(Deserialize)]
struct Listing {
    result: Vec<Registered>,
    result_info: Totals,
}

#[derive(Deserialize)]
struct Totals {
    total_count: u64,
}

#[derive(Deserialize)]
struct Registered {
    id: String,
    hostname: String,
    status: String,
    ssl: Option<Certificate>,
    #[serde(default)]
    created_at: String,
}

#[derive(Deserialize)]
struct Certificate {
    status: String,
}

impl Registered {
    fn is_live(&self) -> bool {
        matches!(self.status.as_str(), "active" | "active_redeploying")
            && self.ssl.as_ref().is_some_and(|ssl| ssl.status == "active")
    }

    /// When it was registered, for a host that never pointed here or no longer does.
    ///
    /// The certificate has no say: a working domain is between two of them while one
    /// is renewed.
    fn abandoned_since(&self) -> Option<DateTime<Utc>> {
        let created = DateTime::parse_from_rfc3339(&self.created_at)
            .ok()?
            .to_utc();

        (matches!(self.status.as_str(), "pending" | "moved")
            && Utc::now().signed_duration_since(created).num_days() >= SETUP_DAYS)
            .then_some(created)
    }
}

/// The part of a host somebody had to register: `example.com.br` for
/// `go.example.com.br`.
fn site(host: &str) -> &str {
    psl::domain_str(host).unwrap_or(host)
}

fn certificate() -> Value {
    json!({ "method": "http", "type": "dv", "settings": { "min_tls_version": "1.2" } })
}

impl Edge {
    pub fn new(api: &str, settings: &EdgeSettings) -> Self {
        Self {
            http: http::client(),
            hosts_url: format!("{api}/zones/{}/custom_hostnames", settings.zone_id),
            api_token: settings.api_token.clone(),
            origin: settings.origin.clone(),
        }
    }

    /// Registers `host` unless it is there already, and says whether it opens now.
    ///
    /// Meant to be repeated: it stays `false` until the owner points the domain here
    /// and the certificate is out.
    pub async fn open(&self, host: &str) -> Result<bool, EdgeError> {
        let Some(known) = self.find(host).await? else {
            self.register(host).await?;
            return Ok(false);
        };
        if known.is_live() {
            return Ok(true);
        }

        // Sending the certificate settings again restarts the check. Left alone, the
        // edge retries further and further apart and then gives up on the domain.
        self.send(
            self.http
                .patch(format!("{}/{}", self.hosts_url, known.id))
                .json(&json!({ "ssl": certificate() })),
        )
        .await?;

        Ok(false)
    }

    pub async fn close(&self, host: &str) -> Result<(), EdgeError> {
        if let Some(known) = self.find(host).await? {
            self.remove(&known).await?;
        }

        Ok(())
    }

    async fn find(&self, host: &str) -> Result<Option<Registered>, EdgeError> {
        // In the URL as is: like the resolver, it only gets validated host names.
        let found = self.list(&format!("?hostname={host}")).await?;

        // What comes back may be deleted: the filter is not trusted to be exact.
        Ok(found
            .result
            .into_iter()
            .find(|known| known.hostname == host))
    }

    async fn register(&self, host: &str) -> Result<(), EdgeError> {
        self.make_room(host).await?;

        // The origin is named even when the zone has a default one: the default is
        // asked for the customer's own host in the TLS handshake, and it has no
        // certificate for that.
        self.send(self.http.post(&self.hosts_url).json(&json!({
            "hostname": host,
            "custom_origin_server": self.origin,
            "ssl": certificate(),
        })))
        .await?;

        Ok(())
    }

    /// Checks that `host` fits, taking the place of an abandoned one if it has to.
    ///
    /// The limit per account is not enough to share the edge: names under one domain
    /// are free to make, and so are accounts.
    async fn make_room(&self, host: &str) -> Result<(), EdgeError> {
        let held = self.list(&format!("?per_page={MAX_HOSTS}")).await?;

        let neighbours: Vec<&Registered> = held
            .result
            .iter()
            .filter(|known| site(&known.hostname) == site(host))
            .collect();
        let (candidates, refusal) = if neighbours.len() >= MAX_DOMAINS {
            (neighbours, EdgeError::Crowded)
        } else if held.result_info.total_count >= MAX_HOSTS {
            (held.result.iter().collect(), EdgeError::Full)
        } else {
            return Ok(());
        };

        // One that used to work goes last: its DNS may be back in an hour.
        let (_, oldest) = candidates
            .into_iter()
            .filter_map(|known| Some(((known.status == "moved", known.abandoned_since()?), known)))
            .min_by_key(|(order, _)| *order)
            .ok_or(refusal)?;
        tracing::info!(host = oldest.hostname, "abandoned domain gave its place");

        self.remove(oldest).await
    }

    async fn remove(&self, known: &Registered) -> Result<(), EdgeError> {
        self.send(self.http.delete(format!("{}/{}", self.hosts_url, known.id)))
            .await?;

        Ok(())
    }

    async fn list(&self, query: &str) -> Result<Listing, EdgeError> {
        let response = self
            .send(self.http.get(format!("{}{query}", self.hosts_url)))
            .await?;

        Ok(response.json().await?)
    }

    async fn send(&self, request: reqwest::RequestBuilder) -> Result<reqwest::Response, EdgeError> {
        let response = request
            .bearer_auth(self.api_token.expose_secret())
            .send()
            .await?;
        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }

        let detail = response.text().await.unwrap_or_default();
        Err(EdgeError::Refused(format!("{status}: {detail}")))
    }
}

#[cfg(test)]
mod tests {
    use secrecy::SecretString;

    use super::{CLOUDFLARE, Edge, site};
    use crate::configuration::EdgeSettings;

    #[test]
    fn a_site_is_what_somebody_had_to_register() {
        assert_eq!(site("a.b.example.com"), "example.com");
        assert_eq!(site("go.loja.com.br"), "loja.com.br");
        assert_eq!(site("outra.com.br"), "outra.com.br");
    }

    #[test]
    fn debug_never_prints_the_token() {
        let edge = Edge::new(
            CLOUDFLARE,
            &EdgeSettings {
                api_token: SecretString::from("a-very-secret-token"),
                zone_id: "abc123".to_owned(),
                origin: "customers.example.com".to_owned(),
            },
        );
        let printed = format!("{edge:?}");

        assert!(!printed.contains("a-very-secret-token"), "{printed}");
        assert!(printed.contains("abc123"));
    }
}
