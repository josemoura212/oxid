//! Proof that an account controls a domain: a TXT record only its owner can publish.

use serde::Deserialize;

const RESOLVER: &str = "https://cloudflare-dns.com/dns-query";

/// Where TXT records are read from.
///
/// DNS over HTTPS, so this is one request on the HTTP client the service already
/// has instead of a resolver library.
#[derive(Debug, Clone)]
pub enum Dns {
    Https(reqwest::Client),
    /// Answers every question with these records. For tests.
    Fixed(Vec<String>),
}

#[derive(Deserialize)]
struct Response {
    /// Absent when the name has no record of the type asked for.
    #[serde(default, rename = "Answer")]
    answer: Vec<Record>,
}

#[derive(Deserialize)]
struct Record {
    /// TXT data arrives in its zone-file form, quotes included.
    data: String,
}

impl Dns {
    /// `name` goes into the URL as is, so it has to be a validated host name.
    pub async fn has_txt(&self, name: &str, value: &str) -> Result<bool, reqwest::Error> {
        let records = match self {
            Self::Fixed(records) => records.clone(),
            Self::Https(http) => http
                .get(format!("{RESOLVER}?name={name}&type=TXT"))
                .header("accept", "application/dns-json")
                .send()
                .await?
                .error_for_status()?
                .json::<Response>()
                .await?
                .answer
                .into_iter()
                .map(|record| record.data)
                .collect(),
        };

        Ok(records
            .iter()
            .any(|record| record.trim_matches('"') == value))
    }
}
