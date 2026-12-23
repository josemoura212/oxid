//! The CDN in front of the service, which only answers for a customer's domain once
//! the domain is registered there: Cloudflare for `SaaS`, custom hostnames.

use secrecy::{ExposeSecret, SecretString};
use serde::Deserialize;
use serde_json::{Value, json};
use thiserror::Error;

use crate::{configuration::EdgeSettings, http};

pub const CLOUDFLARE: &str = "https://api.cloudflare.com/client/v4";

/// What the plan includes. Every host past this one is billed monthly.
const MAX_HOSTS: u64 = 100;

#[derive(Debug, Error)]
pub enum EdgeError {
    #[error(transparent)]
    Http(#[from] reqwest::Error),

    #[error("{0}")]
    Refused(String),

    #[error("the edge already holds {MAX_HOSTS} domains")]
    Full,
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
            self.send(self.http.delete(format!("{}/{}", self.hosts_url, known.id)))
                .await?;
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
        if self.list("").await?.result_info.total_count >= MAX_HOSTS {
            return Err(EdgeError::Full);
        }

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

    use super::{CLOUDFLARE, Edge};
    use crate::configuration::EdgeSettings;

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
