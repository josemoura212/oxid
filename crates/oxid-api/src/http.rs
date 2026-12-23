//! The HTTP client every outbound call shares.

use std::time::Duration;

/// How long an outbound call may take before it is abandoned.
///
/// Bounded because these calls run inside request handlers. A provider that hangs
/// would hold the connection and make the feature look broken.
const TIMEOUT: Duration = Duration::from_secs(10);

/// Builds a client with a timeout and the process-wide TLS provider.
///
/// Meant to be called once per dependency and cloned: a `reqwest::Client` owns the
/// connection pool, and one per call would open a fresh TLS session every time.
pub fn client() -> reqwest::Client {
    // `Err` only means a provider is already installed, which is what this wants.
    let _ = rustls::crypto::ring::default_provider().install_default();

    reqwest::Client::builder()
        .timeout(TIMEOUT)
        .build()
        .unwrap_or_else(|err| {
            // The default client has **no timeout**, so falling back silently would
            // trade the bounded call promised above for one that can hang forever.
            tracing::error!(%err, "falling back to an HTTP client with no timeout");
            reqwest::Client::default()
        })
}
