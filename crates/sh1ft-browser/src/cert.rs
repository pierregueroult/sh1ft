//! Which certificate errors the browser lets through.

/// True only when the URL's scheme is `http`, `https`, `ws` or `wss` and its host is exactly
/// `localhost`, `127.0.0.1` or `::1`, on any port. No suffix match: `a.localhost` and
/// `localhost.example` are refused, and so is `about:blank?://localhost/`, whose `://` is not
/// the end of a scheme.
pub fn accepted_host(url: &str) -> bool {
    host(url).is_some_and(|host| {
        ["localhost", "127.0.0.1", "::1"]
            .iter()
            .any(|local| host.eq_ignore_ascii_case(local))
    })
}

/// The schemes whose URLs have a network host.
const NETWORK_SCHEMES: [&str; 4] = ["http", "https", "ws", "wss"];

/// The host of `scheme://[user@]host[:port][/?#...]` for a network scheme, brackets of an IPv6
/// address removed. Everything before the first `://` must be the scheme itself, so `about:`,
/// `data:`, `blob:` or `file:` URLs that carry a `://` further on have no host here. `\` ends the
/// authority, as WHATWG has it for these schemes.
fn host(url: &str) -> Option<&str> {
    let (scheme, rest) = url.split_once("://")?;
    if !NETWORK_SCHEMES
        .iter()
        .any(|network| scheme.eq_ignore_ascii_case(network))
    {
        return None;
    }
    let authority = rest.split(['/', '\\', '?', '#']).next()?;
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    if let Some(bracketed) = host_port.strip_prefix('[') {
        let (host, after) = bracketed.split_once(']')?;
        return (after.is_empty() || after.starts_with(':')).then_some(host);
    }
    host_port.split(':').next()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_three_local_hosts_pass() {
        for url in [
            "https://localhost:5173/x",
            "https://127.0.0.1/",
            "https://[::1]:8443/",
        ] {
            assert!(accepted_host(url), "{url} should pass");
        }
        for url in [
            "https://localhost.evil.com/",
            "https://a.localhost/",
            "https://127.0.0.2/",
            "https://example.com/",
            "https://evil.com\\@localhost/",
            "https://evil.com\\localhost/",
        ] {
            assert!(!accepted_host(url), "{url} should be refused");
        }
    }

    #[test]
    fn any_network_scheme_and_port_on_the_three_hosts() {
        for url in [
            "wss://localhost:9000/socket",
            "http://127.0.0.1:8080",
            "https://[::1]/",
            "https://LOCALHOST/",
            "https://localhost?x=1",
            "https://localhost#top",
        ] {
            assert!(accepted_host(url), "{url} should pass");
        }
    }

    /// `://` later in a URL is not a scheme's end: these keep their page's origin, or have no
    /// network host at all.
    #[test]
    fn only_network_schemes_have_a_local_host() {
        for url in [
            "about:blank?://localhost/",
            "data:text/html,://localhost/",
            "javascript:x//://localhost",
            "blob:https://localhost/0f1e2d3c-4b5a-6978-8a9b-0c1d2e3f4a5b",
            "file://localhost/x",
            "ftp://localhost/",
            "chrome://localhost/",
            "://localhost/",
            "1http://localhost/",
        ] {
            assert!(!accepted_host(url), "{url} should be refused");
        }
        for url in [
            "HTTPS://localhost/",
            "Ws://127.0.0.1:9000/",
            "wss://[::1]/",
            "http://LocalHost:3000/",
        ] {
            assert!(accepted_host(url), "{url} should pass");
        }
    }

    #[test]
    fn credentials_and_lookalikes_are_refused() {
        for url in [
            "https://localhost@example.com/",
            "https://localhost:443@example.com/",
            "https://example.com/localhost",
            "https://example.com/?to=https://localhost/",
            "https://localhost./",
            "https://[::2]/",
            "https://[::1].example.com/",
            "https://127.0.0.1.example.com/",
            "localhost",
            "https:///",
            "",
        ] {
            assert!(!accepted_host(url), "{url} should be refused");
        }
    }
}
