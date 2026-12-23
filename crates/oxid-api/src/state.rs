use std::{num::NonZeroUsize, sync::Arc};

use anyhow::Context;
use sqlx::{PgPool, postgres::PgPoolOptions};
use url::Url;

use crate::{
    analytics::{self, ClickSink, ClickTx},
    auth::{
        onetime::OneTimeTokens,
        password::{Decoy, Hasher},
        session::SessionStore,
    },
    cache::{self, Cache},
    configuration::Settings,
    dns::Dns,
    domain_connect::{self, DomainConnect},
    edge::{self, Edge},
    email::Mailer,
    http,
};

#[derive(Debug, Clone)]
pub struct AppState {
    pub db_pool: PgPool,
    pub cache: Cache,
    pub sessions: SessionStore,
    /// Confirmation and password-reset links. Same Redis as the sessions, and
    /// for the same reason: both have to be revocable the instant they are used.
    pub tokens: OneTimeTokens,
    /// Sends the two messages the account flow depends on. Disabled in
    /// development and in tests, where it logs the link instead.
    pub mailer: Mailer,
    /// Where the links in those messages point — the front end, which is not
    /// necessarily where the API lives.
    pub site_url: String,
    /// Reads the TXT record that proves an account controls a custom domain.
    pub dns: Dns,
    /// Opens a proved domain at the CDN. `None` where that is done by hand.
    pub edge: Option<Edge>,
    /// Signs the links that create a domain's records at the DNS provider.
    pub domain_connect: Option<Arc<DomainConnect>>,
    /// Whether an unconfirmed address may sign in. See
    /// [`crate::configuration::EmailSettings::require_confirmation`] for what
    /// turning it off costs.
    pub require_confirmation: bool,
    /// The write side: the redirect emits a click here, and a background worker
    /// batches into ClickHouse. A no-op when analytics is disabled.
    pub clicks_tx: ClickTx,
    /// The read side: the dashboard endpoint asks this for a code's summary. The
    /// worker holds its own clone for writing; this one only ever reads.
    pub clicks: ClickSink,
    pub base_url: String,
    pub proxy_hops: NonZeroUsize,
    /// See [`crate::configuration::ApplicationSettings::domains_account`].
    pub domains_account: Option<i64>,
    /// Runs Argon2 off the runtime and under a concurrency cap. Holds the decoy,
    /// so the unknown-e-mail path costs the same as the known one — and takes a
    /// slot like any other, or it would be a way around the cap.
    pub hasher: Hasher,
    /// Derived from `base_url`, not configured separately: a `Secure` cookie is
    /// dropped by the browser over plain HTTP, so hardcoding it would break
    /// local development in a way that looks like a bug in the login code.
    pub secure_cookies: bool,
    pub session_ttl_seconds: i64,
}

impl AppState {
    pub fn can_connect_domains(&self, user_id: i64) -> bool {
        self.domains_account
            .is_none_or(|account| account == user_id)
    }

    /// `connect`, not `connect_lazy`: opens the first connection right away,
    /// so a database that is down fails the boot, not the first request.
    ///
    /// Redis is checked here too. A cache that is down at boot is almost always
    /// a misconfiguration, and failing loudly beats serving every read from
    /// Postgres without anyone noticing. Once running, cache errors are
    /// swallowed — see [`Cache`]. Sessions do not get that treatment, because a
    /// session that fails to store is a login that only appears to work.
    pub async fn connect(settings: &Settings) -> anyhow::Result<Self> {
        let db_pool = PgPoolOptions::new()
            .max_connections(settings.database.max_connections)
            .acquire_timeout(settings.database.acquire_timeout())
            .connect_with(settings.database.connect_options())
            .await
            .context("failed to connect to Postgres")?;

        let conn = cache::connect(&settings.cache)
            .await
            .context("failed to connect to Redis")?;

        let cache = Cache::new(conn.clone(), settings.cache.negative_ttl_seconds);
        let sessions = SessionStore::new(conn.clone(), settings.session.ttl_seconds);
        let tokens = OneTimeTokens::new(conn);

        // Built, not connected: Resend is one HTTPS call per message, so there is
        // nothing to check at boot. An unusable key surfaces at send time, which
        // is why `Mailer::new` refuses to quietly downgrade to disabled.
        let mailer = Mailer::new(&settings.email);
        tracing::info!(
            provider = mailer.provider().unwrap_or("none"),
            require_confirmation = settings.email.require_confirmation,
            "email configured"
        );

        let edge = settings
            .edge
            .as_ref()
            .map(|settings| Edge::new(edge::CLOUDFLARE, settings));
        let domain_connect = settings
            .domain_connect
            .as_ref()
            .map(|connect| {
                let base_url = Url::parse(&settings.application.base_url)?;
                let provider = base_url.host_str().context("the base url has no host")?;
                DomainConnect::new(domain_connect::CLOUDFLARE, provider, connect).map(Arc::new)
            })
            .transpose()?;
        tracing::info!(
            managed = edge.is_some(),
            one_click = domain_connect.is_some(),
            "custom domains configured"
        );

        let decoy = Decoy::generate().context("failed to build the login decoy hash")?;
        let hasher = Hasher::new(
            settings.rate_limit.hash_concurrency,
            settings.rate_limit.hash_wait(),
            decoy,
        );

        // Off by default. When a backend is selected it creates the table, now or
        // once the server answers — analytics never fails the boot, because the
        // redirect does not depend on it. See [`ClickSink::connect`].
        let clicks = ClickSink::connect(&settings.analytics).await;
        // The worker takes its own clone to write with; `clicks` stays for the
        // dashboard to read. `spawn` returns a no-op sender when the sink is off.
        let clicks_tx = analytics::spawn(clicks.clone());

        let base_url = settings.application.base_url.clone();
        let secure_cookies = base_url.starts_with("https://");

        let session_ttl_seconds = i64::try_from(settings.session.ttl_seconds)
            .context("session ttl does not fit in i64")?;

        Ok(Self {
            db_pool,
            cache,
            sessions,
            tokens,
            mailer,
            site_url: settings.email.site_url.clone(),
            dns: Dns::Https(http::client()),
            edge,
            domain_connect,
            require_confirmation: settings.email.require_confirmation,
            clicks_tx,
            clicks,
            base_url,
            proxy_hops: settings.application.proxy_hops,
            domains_account: settings.application.domains_account,
            hasher,
            secure_cookies,
            session_ttl_seconds,
        })
    }
}
