/// A git remote reduced to what the forge needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Remote {
    pub host: String,
    pub project: String,
}

/// Parses `git@host:group/proj.git`, `ssh://git@host:2222/group/proj.git` and
/// `https://host[:port]/group/proj(.git)`.
///
/// The port is dropped for SSH (it is not the web port) and kept for HTTP(S).
/// Returns `None` when the host is empty or malformed.
pub fn parse_remote(url: &str) -> Option<Remote> {
    let url = url.trim();
    let (host, project) = match url.split_once("://") {
        Some((scheme, rest)) => parse_url_form(scheme, rest)?,
        None => parse_scp_form(url)?,
    };
    let project = project.trim_matches('/');
    let project = project.strip_suffix(".git").unwrap_or(project);
    if !valid_host(&host) || project.is_empty() {
        return None;
    }
    Some(Remote {
        host,
        project: project.to_string(),
    })
}

fn parse_scp_form(url: &str) -> Option<(String, &str)> {
    let (authority, path) = url.split_once(':')?;
    let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    Some((host.to_string(), path))
}

fn parse_url_form<'a>(scheme: &str, rest: &'a str) -> Option<(String, &'a str)> {
    let (authority, path) = rest.split_once('/')?;
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let (host, port) = match host_port.split_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (host_port, None),
    };
    if let Some(p) = port
        && (p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    // Schemes are case-insensitive (RFC 3986): `HTTPS://` keeps its port as git does.
    let keep_port = matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https");
    let host = match port {
        Some(p) if keep_port => format!("{host}:{p}"),
        _ => host.to_string(),
    };
    Some((host, path))
}

/// Allowlist: `[A-Za-z0-9.-]+` with an optional `:port` (digits).
pub(crate) fn valid_host(host: &str) -> bool {
    let (name, port) = match host.split_once(':') {
        Some((n, p)) => (n, Some(p)),
        None => (host, None),
    };
    !name.is_empty()
        && !name.starts_with(['.', '-'])
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
        && port.is_none_or(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn remote(host: &str, project: &str) -> Option<Remote> {
        Some(Remote {
            host: host.into(),
            project: project.into(),
        })
    }

    #[test]
    fn parses_the_supported_forms() {
        let cases = [
            (
                "git@gitlab.example.invalid:altelis-demo/sub/hotel-vaulnaire-demo.git",
                remote(
                    "gitlab.example.invalid",
                    "altelis-demo/sub/hotel-vaulnaire-demo",
                ),
            ),
            (
                "ssh://git@gitlab.example.invalid:2222/altelis-demo/hotel-vaulnaire-demo.git",
                remote(
                    "gitlab.example.invalid",
                    "altelis-demo/hotel-vaulnaire-demo",
                ),
            ),
            (
                "https://gitlab.example.invalid/altelis-demo/hotel-vaulnaire-demo",
                remote(
                    "gitlab.example.invalid",
                    "altelis-demo/hotel-vaulnaire-demo",
                ),
            ),
            (
                "HTTPS://gitlab.example.invalid:8443/altelis-demo/hotel-vaulnaire-demo.git",
                remote(
                    "gitlab.example.invalid:8443",
                    "altelis-demo/hotel-vaulnaire-demo",
                ),
            ),
            (
                "https://gitlab.example.invalid:8443/altelis-demo/hotel-vaulnaire-demo.git",
                remote(
                    "gitlab.example.invalid:8443",
                    "altelis-demo/hotel-vaulnaire-demo",
                ),
            ),
            (
                "https://oauth2:secret@gitlab.example.invalid/altelis-demo/p.git",
                remote("gitlab.example.invalid", "altelis-demo/p"),
            ),
            (
                "git@github.com:someone/repo.git",
                remote("github.com", "someone/repo"),
            ),
        ];
        for (input, expected) in cases {
            assert_eq!(parse_remote(input), expected, "{input}");
        }
    }

    #[test]
    fn refuses_malformed_remotes() {
        for input in [
            "https://a@b:c/x",
            "https://a@b:c:d/x",
            "https:///group/proj",
            "git@:group/proj.git",
            "git@host:",
            "https://host/",
            "not a remote",
            "https://ho st/group/proj",
            "https://host_x/group/proj",
            "https://-host/group/proj",
            "https://ho%73t/group/proj",
            "",
        ] {
            assert_eq!(parse_remote(input), None, "{input}");
        }
    }

    #[test]
    fn host_allowlist() {
        for ok in [
            "gitlab.example.invalid",
            "gitlab.example.invalid:8443",
            "a-b.c",
        ] {
            assert!(valid_host(ok), "{ok}");
        }
        for bad in [
            "",
            "a b",
            "a/b",
            "a@b",
            "a_b",
            "a:",
            "a:1x",
            "a:1:2",
            ".a",
            "-a",
            "a\n",
            "hôtel.example",
        ] {
            assert!(!valid_host(bad), "{bad:?}");
        }
    }
}
