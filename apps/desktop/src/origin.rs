use url::{Host, Url};

pub const DEFAULT_BEACON: &str = "https://cairn.build";

fn loopback(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain("localhost")) => true,
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        _ => false,
    }
}

fn web_url(value: &str) -> Option<Url> {
    let url = Url::parse(value).ok()?;
    (url.username().is_empty()
        && url.password().is_none()
        && (url.scheme() == "https" || (url.scheme() == "http" && loopback(&url))))
    .then_some(url)
}

pub fn beacon(value: &str) -> Option<Url> {
    web_url(value)
        .filter(|url| url.path() == "/" && url.query().is_none() && url.fragment().is_none())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_secure_origin_or_local_development_server() {
        for value in [
            DEFAULT_BEACON,
            "http://127.0.0.1:5189",
            "http://[::1]:5189",
            "http://localhost:5189/",
        ] {
            assert!(beacon(value).is_some());
        }
        for value in [
            "file:///etc",
            "https://user@example.com",
            "https://example.com/path",
            "http://example.com",
            "http://localhost.example.com",
            "https://example.com/?query",
            "https://example.com/#fragment",
        ] {
            assert!(beacon(value).is_none());
        }
    }
}
