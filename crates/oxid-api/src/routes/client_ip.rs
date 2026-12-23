//! Which address a request came from, for the limiters and the visitor count.

use std::{
    net::{IpAddr, Ipv6Addr, SocketAddr},
    num::NonZeroUsize,
    str,
};

use axum::{
    extract::ConnectInfo,
    http::{HeaderMap, Request},
};
use tower_governor::{GovernorError, key_extractor::KeyExtractor};

/// The `hops`-th `X-Forwarded-For` entry counted from the right.
///
/// Each proxy appends the address of whoever called it, so only the last `hops`
/// entries were written by the proxies in front of this service; anything further
/// left is whatever the caller sent. A shorter list gives its first entry.
pub(super) fn forwarded_ip(headers: &HeaderMap, hops: NonZeroUsize) -> Option<IpAddr> {
    let entry = headers
        .get_all("x-forwarded-for")
        .iter()
        .rev()
        .flat_map(|value| value.as_bytes().rsplit(|&byte| byte == b','))
        .take(hops.get())
        .last()?;

    str::from_utf8(entry).ok()?.trim().parse().ok()
}

/// One IPv6 subscriber holds a whole /64, so a bucket per address would be a
/// fresh budget on every request.
const fn bucket(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V6(v6) => {
            let [a, b, c, d, ..] = v6.segments();
            IpAddr::V6(Ipv6Addr::new(a, b, c, d, 0, 0, 0, 0))
        }
        v4 @ IpAddr::V4(_) => v4,
    }
}

/// The rate limiters' key. The socket address stands in when the header gives
/// nothing usable, which is a request that did not come through the proxies.
#[derive(Debug, Clone, Copy)]
pub(super) struct ClientIp {
    pub(super) hops: NonZeroUsize,
}

impl KeyExtractor for ClientIp {
    type Key = IpAddr;

    fn extract<T>(&self, req: &Request<T>) -> Result<IpAddr, GovernorError> {
        forwarded_ip(req.headers(), self.hops)
            .or_else(|| {
                req.extensions()
                    .get::<ConnectInfo<SocketAddr>>()
                    .map(|info| info.0.ip())
            })
            .map(bucket)
            .ok_or(GovernorError::UnableToExtractKey)
    }
}

#[cfg(test)]
mod tests {
    use std::{
        net::{IpAddr, SocketAddr},
        num::NonZeroUsize,
        time::Duration,
    };

    use axum::{
        extract::ConnectInfo,
        http::{HeaderMap, HeaderValue, Request},
    };
    use tower_governor::{governor::GovernorConfigBuilder, key_extractor::KeyExtractor};

    use super::{ClientIp, forwarded_ip};

    const TWO: NonZeroUsize = NonZeroUsize::MIN.saturating_add(1);

    fn forwarded(values: &[&'static str]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for value in values {
            headers.append("x-forwarded-for", HeaderValue::from_static(value));
        }
        headers
    }

    fn address(raw: &str) -> IpAddr {
        raw.parse().unwrap()
    }

    #[test]
    fn the_entry_is_counted_from_the_right() {
        let headers = forwarded(&["192.0.2.1, 203.0.113.7, 198.51.100.1"]);

        assert_eq!(
            forwarded_ip(&headers, NonZeroUsize::MIN),
            Some(address("198.51.100.1"))
        );
        assert_eq!(forwarded_ip(&headers, TWO), Some(address("203.0.113.7")));
    }

    #[test]
    fn a_repeated_header_is_one_list_in_order() {
        let headers = forwarded(&["192.0.2.1, 203.0.113.7", "198.51.100.1"]);

        assert_eq!(forwarded_ip(&headers, TWO), Some(address("203.0.113.7")));
    }

    #[test]
    fn a_list_shorter_than_the_hops_gives_its_first_entry() {
        let headers = forwarded(&["203.0.113.7"]);

        assert_eq!(forwarded_ip(&headers, TWO), Some(address("203.0.113.7")));
    }

    #[test]
    fn an_entry_that_is_not_an_address_is_no_key() {
        let headers = forwarded(&["203.0.113.7, unknown"]);

        assert_eq!(forwarded_ip(&headers, NonZeroUsize::MIN), None);
        assert_eq!(forwarded_ip(&HeaderMap::new(), NonZeroUsize::MIN), None);
    }

    #[test]
    fn the_socket_stands_in_when_there_is_no_header() {
        let mut request = Request::new(());
        request
            .extensions_mut()
            .insert(ConnectInfo(SocketAddr::from(([192, 0, 2, 9], 4000))));

        let key = ClientIp {
            hops: NonZeroUsize::MIN,
        }
        .extract(&request)
        .ok();

        assert_eq!(key, Some(address("192.0.2.9")));
    }

    #[tokio::test]
    async fn the_sweep_forgets_clients_whose_budget_is_full_again() {
        let config = GovernorConfigBuilder::default()
            .period(Duration::from_millis(1))
            .burst_size(1)
            .key_extractor(ClientIp {
                hops: NonZeroUsize::MIN,
            })
            .finish()
            .unwrap();
        let limiter = config.limiter().clone();

        assert!(limiter.check_key(&"203.0.113.7".parse().unwrap()).is_ok());
        assert!(!limiter.is_empty(), "the client was never recorded");
        tokio::time::sleep(Duration::from_millis(20)).await;

        let swept = limiter.clone();
        tokio::spawn(crate::metrics::every(Duration::from_mins(1), move || {
            swept.retain_recent();
        }));
        tokio::time::sleep(Duration::from_millis(20)).await;

        assert!(limiter.is_empty(), "the idle client was kept");
    }
}
