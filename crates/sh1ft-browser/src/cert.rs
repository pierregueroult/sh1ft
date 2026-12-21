//! Which certificate errors the browser lets through.

/// True only when the URL's host is exactly `localhost`, `127.0.0.1` or `::1`, on any port and
/// any scheme. No suffix match: `a.localhost` and `localhost.example` are refused.
pub fn accepted_host(url: &str) -> bool {
    host(url).is_some_and(|host| {
        ["localhost", "127.0.0.1", "::1"]
            .iter()
            .any(|local| host.eq_ignore_ascii_case(local))
    })
}

/// The host of `scheme://[user@]host[:port][/?#...]`, brackets of an IPv6 address removed.
/// `\` ends the authority, as WHATWG has it for `http`, `https`, `ws`, `wss` and `file`.
fn host(url: &str) -> Option<&str> {
    let (_, rest) = url.split_once("://")?;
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
    fn any_scheme_and_port_on_the_three_hosts() {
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
