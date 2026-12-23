//! One-click DNS setup: a signed link to the page where Cloudflare creates the records
//! of a custom domain, once its owner agrees. See <https://www.domainconnect.org>.

use std::iter::successors;

use anyhow::Context;
use aws_lc_rs::{
    rand::SystemRandom,
    signature::{RSA_PKCS1_SHA256, RsaKeyPair},
};
use base64::{Engine, prelude::BASE64_STANDARD};
use secrecy::ExposeSecret;
use url::form_urlencoded::byte_serialize;

use crate::{configuration::DomainConnectSettings, dns::Dns, edge::site, http};

pub const CLOUDFLARE: &str = "https://api.cloudflare.com/client/v4/dns/domainconnect";

/// What a zone on Cloudflare publishes under `_domainconnect`. Compared and never
/// requested: whoever owns the zone can write anything there.
const DISCOVERY: &str = "api.cloudflare.com/client/v4/dns/domainconnect";

const CONSENT_PAGE: &str = "https://dash.cloudflare.com/domainconnect";

const SERVICE: &str = "custom-domain";

/// How far up from the host its zone is looked for. Each step is a DNS question.
const MAX_STEPS: usize = 4;

pub struct DomainConnect {
    http: reqwest::Client,
    template_url: String,
    apply_url: String,
    key: RsaKeyPair,
    key_host: String,
}

/// Hand-written so the key cannot reach a log through a derived `Debug`.
impl std::fmt::Debug for DomainConnect {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DomainConnect")
            .field("template_url", &self.template_url)
            .field("key_host", &self.key_host)
            .finish_non_exhaustive()
    }
}

/// The host and the names above it, down to the one somebody registered.
fn zones(host: &str) -> impl Iterator<Item = &str> {
    let site = site(host);

    successors(Some(host), move |name| {
        (*name != site)
            .then(|| name.split_once('.').map(|(_, parent)| parent))
            .flatten()
    })
    .take(MAX_STEPS)
}

impl DomainConnect {
    /// `provider` is the service's own domain, which is how its template is filed.
    pub fn new(
        api: &str,
        provider: &str,
        settings: &DomainConnectSettings,
    ) -> anyhow::Result<Self> {
        let key = BASE64_STANDARD
            .decode(settings.private_key.expose_secret().trim())
            .context("the domain connect key is not base64")?;
        let key = RsaKeyPair::from_pkcs8(&key)
            .map_err(|err| anyhow::anyhow!("the domain connect key is not RSA PKCS#8: {err}"))?;
        let template = format!("v2/domainTemplates/providers/{provider}/services/{SERVICE}");

        Ok(Self {
            http: http::client(),
            template_url: format!("{api}/{template}"),
            apply_url: format!("{CONSENT_PAGE}/{template}/apply"),
            key,
            key_host: settings.key_host.clone(),
        })
    }

    /// Where the owner of `host` approves its records in `zone`, or `None` when that
    /// cannot be done for this domain.
    pub async fn link(
        &self,
        zone: &str,
        host: &str,
        token: &str,
    ) -> anyhow::Result<Option<String>> {
        // The template requires a name under the zone.
        let Some(name) = host
            .strip_suffix(zone)
            .and_then(|name| name.strip_suffix('.'))
        else {
            return Ok(None);
        };
        // Cloudflare lists a template only after accepting it.
        let listed = self.http.get(&self.template_url).send().await?;
        if !listed.status().is_success() {
            return Ok(None);
        }

        self.signed(&format!("domain={zone}&host={name}&token={token}"))
            .map(Some)
    }

    /// `query` has to be sorted by name already: that is the form that gets signed.
    fn signed(&self, query: &str) -> anyhow::Result<String> {
        let mut signature = vec![0; self.key.public_modulus_len()];
        self.key
            .sign(
                &RSA_PKCS1_SHA256,
                &SystemRandom::new(),
                query.as_bytes(),
                &mut signature,
            )
            .map_err(|_| anyhow::anyhow!("could not sign the domain connect link"))?;
        let signature = BASE64_STANDARD.encode(signature);
        let signature: String = byte_serialize(signature.as_bytes()).collect();

        // Cloudflare wants the signature last.
        Ok(format!(
            "{}?{query}&key={}&sig={signature}",
            self.apply_url, self.key_host
        ))
    }
}

/// The zone `host` lives in, when Cloudflare is the one serving it.
pub async fn zone_on_cloudflare<'a>(dns: &Dns, host: &'a str) -> anyhow::Result<Option<&'a str>> {
    for zone in zones(host) {
        let found = dns.txt(&format!("_domainconnect.{zone}")).await?;
        if !found.is_empty() {
            return Ok(found
                .iter()
                .any(|record| record == DISCOVERY)
                .then_some(zone));
        }
    }

    Ok(None)
}

#[cfg(test)]
mod tests {
    use aws_lc_rs::{
        encoding::{AsDer, Pkcs8V1Der},
        rsa::KeySize,
        signature::{KeyPair, RSA_PKCS1_2048_8192_SHA256, RsaKeyPair, UnparsedPublicKey},
    };
    use axum::{Router, routing::get};
    use base64::{Engine, prelude::BASE64_STANDARD};
    use url::Url;

    use super::{DomainConnect, zones};
    use crate::configuration::DomainConnectSettings;

    #[test]
    fn the_zone_is_looked_for_up_to_the_registered_name() {
        let up = |host| zones(host).collect::<Vec<_>>();

        assert_eq!(up("go.loja.com.br"), ["go.loja.com.br", "loja.com.br"]);
        assert_eq!(up("example.com"), ["example.com"]);
        assert_eq!(up("a.b.c.d.e.example.com").len(), 4);
    }

    fn connect_through(api: &str, key: &RsaKeyPair) -> DomainConnect {
        let der = AsDer::<Pkcs8V1Der<'_>>::as_der(key).unwrap();
        let settings = DomainConnectSettings {
            private_key: BASE64_STANDARD.encode(der.as_ref()).into(),
            key_host: "_key1".to_owned(),
        };
        DomainConnect::new(api, "oxid.test", &settings).unwrap()
    }

    /// A provider that lists only the template of `oxid.test`.
    async fn provider() -> String {
        let api = Router::new().route(
            "/v2/domainTemplates/providers/oxid.test/services/custom-domain",
            get(|| async { "{}" }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, api).await });

        format!("http://{address}")
    }

    #[tokio::test]
    async fn the_link_carries_a_signature_the_public_key_accepts() {
        let key = RsaKeyPair::generate(KeySize::Rsa2048).unwrap();
        let connect = connect_through(&provider().await, &key);

        let link = connect
            .link("example.com", "go.eu.example.com", "abc")
            .await
            .unwrap()
            .unwrap();

        let (page, sent) = link.split_once('?').unwrap();
        assert_eq!(
            page,
            "https://dash.cloudflare.com/domainconnect/v2/domainTemplates/providers/oxid.test/services/custom-domain/apply"
        );
        let (signed, signature) = sent.split_once("&key=_key1&sig=").unwrap();
        assert_eq!(signed, "domain=example.com&host=go.eu&token=abc");
        assert!(!signature.contains(['+', '/', '=', '&']), "{signature}");

        let link = Url::parse(&link).unwrap();
        let (_, signature) = link.query_pairs().last().unwrap();
        let signature = BASE64_STANDARD.decode(signature.as_bytes()).unwrap();
        UnparsedPublicKey::new(&RSA_PKCS1_2048_8192_SHA256, key.public_key().as_ref())
            .verify(signed.as_bytes(), &signature)
            .unwrap();
    }

    #[tokio::test]
    async fn there_is_no_link_for_a_whole_zone_or_an_unlisted_template() {
        let key = RsaKeyPair::generate(KeySize::Rsa2048).unwrap();
        let listed = connect_through(&provider().await, &key);
        let whole_zone = listed.link("example.com", "example.com", "abc").await;
        assert_eq!(whole_zone.unwrap(), None);

        let unlisted = connect_through(&format!("{}/other", provider().await), &key);
        let link = unlisted.link("example.com", "go.example.com", "abc").await;
        assert_eq!(link.unwrap(), None);
    }
}
