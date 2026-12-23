//! Showing URLs in a list.

/// The scheme is noise where every row is a URL. The rest stays intact: two links
/// to the same host differ only after it.
pub fn strip_scheme(url: &str) -> &str {
    url.strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url)
}

/// A short URL as the host, slash included, and the part that identifies it.
pub fn split_short(url: &str) -> (&str, &str) {
    let bare = strip_scheme(url);
    let path = bare.find('/').map_or(0, |slash| slash.saturating_add(1));

    bare.split_at(path)
}

#[cfg(test)]
mod tests {
    use super::{split_short, strip_scheme};

    #[test]
    fn only_the_scheme_is_dropped() {
        assert_eq!(strip_scheme("https://a.com/b?c=d"), "a.com/b?c=d");
        assert_eq!(strip_scheme("http://a.com"), "a.com");
        assert_eq!(strip_scheme("a.com"), "a.com");
    }

    #[test]
    fn a_short_url_splits_after_the_host() {
        assert_eq!(
            split_short("https://oxid.uk/8fK2mQx"),
            ("oxid.uk/", "8fK2mQx")
        );
        assert_eq!(
            split_short("http://localhost:3000/natal-2026"),
            ("localhost:3000/", "natal-2026")
        );
        assert_eq!(split_short("8fK2mQx"), ("", "8fK2mQx"));
    }
}
