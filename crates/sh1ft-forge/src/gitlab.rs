use std::time::Duration;

use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde::Deserialize;
use serde_json::{Value, json};
use ureq::tls::{RootCerts, TlsConfig};

use crate::ForgeError;
use crate::remote::valid_host;
use crate::store::check_token;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_BODY_BYTES: u64 = 1024 * 1024;
const MAX_MESSAGE_CHARS: usize = 200;

/// Everything except the RFC 3986 unreserved characters is escaped, so `/`
/// in a project path becomes `%2F` as the GitLab API expects.
const ENCODE: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');

#[derive(Deserialize)]
struct Project {
    #[serde(default)]
    default_branch: Option<String>,
}

#[derive(Deserialize)]
struct MergeRequest {
    web_url: String,
    #[serde(default)]
    source_project_id: Option<u64>,
    #[serde(default)]
    target_project_id: Option<u64>,
    #[serde(default)]
    project_id: Option<u64>,
}

impl MergeRequest {
    /// True when the branch lives in the target project itself, not in a fork.
    fn is_from_target_project(&self) -> bool {
        match (
            self.source_project_id,
            self.target_project_id.or(self.project_id),
        ) {
            (Some(source), Some(target)) => source == target,
            _ => false,
        }
    }
}

/// Minimal GitLab REST client for merge requests.
pub struct GitLab {
    base: String,
    token: String,
    agent: ureq::Agent,
}

// Hand-written so a debug print can never show the token.
impl std::fmt::Debug for GitLab {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GitLab")
            .field("base", &self.base)
            .finish_non_exhaustive()
    }
}

impl GitLab {
    /// Client for `https://<host>/api/v4`, honouring the environment proxy.
    pub fn for_host(host: &str, token: &str) -> Result<Self, ForgeError> {
        if !valid_host(host) {
            return Err(ForgeError::InvalidInput("host"));
        }
        Self::build(format!("https://{host}/api/v4"), token, true)
    }

    /// Client for an arbitrary base URL (plain http allowed, no proxy). Tests only.
    #[cfg(any(test, feature = "testing"))]
    pub fn with_base(base: &str, token: &str) -> Result<Self, ForgeError> {
        Self::build(base.trim_end_matches('/').to_string(), token, false)
    }

    fn build(base: String, token: &str, use_env_proxy: bool) -> Result<Self, ForgeError> {
        check_token(token)?;
        install_crypto_provider();
        // Redirects are never followed: the token must not reach another host.
        let mut builder = ureq::Agent::config_builder()
            .max_redirects(0)
            .http_status_as_error(false)
            .timeout_global(Some(REQUEST_TIMEOUT))
            .tls_config(
                TlsConfig::builder()
                    .root_certs(RootCerts::PlatformVerifier)
                    .build(),
            );
        if !use_env_proxy {
            builder = builder.proxy(None);
        }
        Ok(Self {
            base,
            token: token.to_string(),
            agent: builder.build().into(),
        })
    }

    /// `Authorization: Bearer` works for personal access tokens and for the
    /// OAuth tokens `glab` gets from a web login; `PRIVATE-TOKEN` only takes
    /// the former (https://docs.gitlab.com/api/rest/authentication/).
    fn authorization(&self) -> String {
        format!("Bearer {}", self.token)
    }

    /// The project's default branch as GitLab knows it (`GET /projects/:id`): the one a merge
    /// request targets. An empty repository has none: `BadResponse`.
    pub fn default_branch(&self, project: &str) -> Result<String, ForgeError> {
        check_text(project, "project")?;
        let url = format!(
            "{}/projects/{}",
            self.base,
            utf8_percent_encode(project, ENCODE),
        );
        let response = self
            .agent
            .get(&url)
            .header("Authorization", &self.authorization())
            .call()
            .map_err(map_transport)?;
        let found: Project = read_json(response, &self.token)?;
        found
            .default_branch
            .filter(|b| !b.trim().is_empty() && !b.chars().any(char::is_control))
            .ok_or(ForgeError::BadResponse)
    }

    /// The web URL of the open merge request from `source`, if any.
    pub fn open_mr(&self, project: &str, source: &str) -> Result<Option<String>, ForgeError> {
        check_text(project, "project")?;
        check_text(source, "source branch")?;
        let url = format!(
            "{}/projects/{}/merge_requests?state=opened&source_branch={}",
            self.base,
            utf8_percent_encode(project, ENCODE),
            utf8_percent_encode(source, ENCODE),
        );
        let response = self
            .agent
            .get(&url)
            .header("Authorization", &self.authorization())
            .call()
            .map_err(map_transport)?;
        let list: Vec<MergeRequest> = read_json(response, &self.token)?;
        Ok(list
            .into_iter()
            .find(MergeRequest::is_from_target_project)
            .map(|mr| mr.web_url))
    }

    /// Creates a merge request and returns its web URL.
    pub fn create_mr(
        &self,
        project: &str,
        source: &str,
        target: &str,
        title: &str,
        description: &str,
        draft: bool,
    ) -> Result<String, ForgeError> {
        check_text(project, "project")?;
        check_text(source, "source branch")?;
        check_text(target, "target branch")?;
        check_text(title, "title")?;
        let title = if draft {
            format!("Draft: {title}")
        } else {
            title.to_string()
        };
        let body = json!({
            "source_branch": source,
            "target_branch": target,
            "title": title,
            "description": description,
        });
        let url = format!(
            "{}/projects/{}/merge_requests",
            self.base,
            utf8_percent_encode(project, ENCODE),
        );
        let response = self
            .agent
            .post(&url)
            .header("Authorization", &self.authorization())
            .content_type("application/json")
            .send(body.to_string())
            .map_err(map_transport)?;
        let created: MergeRequest = read_json(response, &self.token)?;
        Ok(created.web_url)
    }
}

fn check_text(value: &str, what: &'static str) -> Result<(), ForgeError> {
    if value.trim().is_empty() || value.chars().any(char::is_control) {
        return Err(ForgeError::InvalidInput(what));
    }
    Ok(())
}

/// rustls has no built-in provider here (ring is chosen over aws-lc-rs to avoid
/// a cmake build): install it once, process-wide. Another installer winning the
/// race is fine. The ring provider is flagged deprecated in rustls 0.23.48 only
/// for lacking post-quantum key exchange, which is no concern for this client.
#[allow(deprecated)]
fn install_crypto_provider() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

fn read_body(response: &mut ureq::http::Response<ureq::Body>) -> Result<String, ForgeError> {
    response
        .body_mut()
        .with_config()
        .limit(MAX_BODY_BYTES)
        .read_to_string()
        .map_err(|e| match e {
            ureq::Error::BodyExceedsLimit(_) => ForgeError::TooLarge,
            other => map_transport(other),
        })
}

fn read_json<T: serde::de::DeserializeOwned>(
    mut response: ureq::http::Response<ureq::Body>,
    token: &str,
) -> Result<T, ForgeError> {
    let status = response.status().as_u16();
    match status {
        200..=299 => {}
        300..=399 => return Err(ForgeError::Redirect(status)),
        400..=499 => return Err(rejection(status, read_body(&mut response).ok(), token)),
        _ => return Err(ForgeError::Status(status)),
    }
    let text = read_body(&mut response)?;
    serde_json::from_str(&text).map_err(|_| ForgeError::BadResponse)
}

/// `Rejected` when the 4xx body carries a usable `message`, else `Status`.
fn rejection(status: u16, body: Option<String>, token: &str) -> ForgeError {
    let message = body
        .and_then(|b| serde_json::from_str::<Value>(&b).ok())
        .and_then(|v| v.get("message").map(flatten))
        .map(|m| sanitize(&m, token))
        .filter(|m| !m.is_empty());
    match message {
        Some(m) => ForgeError::Rejected(status, m),
        None => ForgeError::Status(status),
    }
}

/// Strings as is, arrays joined with "; ", objects as `key: value`.
fn flatten(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Array(items) => items.iter().map(flatten).collect::<Vec<_>>().join("; "),
        Value::Object(map) => map
            .iter()
            .map(|(k, v)| format!("{k}: {}", flatten(v)))
            .collect::<Vec<_>>()
            .join("; "),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// Strips control characters first (so none can split the token), redacts the
/// token, then truncates.
fn sanitize(message: &str, token: &str) -> String {
    let clean: String = message.chars().filter(|c| !c.is_control()).collect();
    clean
        .replace(token, "[redacted]")
        .chars()
        .take(MAX_MESSAGE_CHARS)
        .collect()
}

/// Maps ureq's error to a kind only: its text may echo parts of the request.
fn map_transport(error: ureq::Error) -> ForgeError {
    match error {
        ureq::Error::Timeout(_) => ForgeError::Timeout,
        ureq::Error::StatusCode(code) => ForgeError::Status(code),
        ureq::Error::BodyExceedsLimit(_) => ForgeError::TooLarge,
        _ => ForgeError::Network,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_redacts_strips_and_truncates() {
        assert_eq!(
            sanitize("bad glpat-x\u{1b}[0m end", "glpat-x"),
            "bad [redacted][0m end"
        );
        // A control character cannot split the token to dodge the redaction.
        assert_eq!(sanitize("gl\npat-x", "glpat-x"), "[redacted]");
        assert_eq!(sanitize(&"a".repeat(500), "t").chars().count(), 200);
    }

    #[test]
    fn flatten_handles_arrays_and_objects() {
        let v: Value =
            serde_json::from_str(r#"{"message":{"base":["a","b"],"title":["c"]}}"#).unwrap();
        assert_eq!(flatten(&v["message"]), "base: a; b; title: c");
    }

    #[test]
    fn for_host_validates_host_and_token() {
        assert!(GitLab::for_host("gitlab.example.invalid", "tok").is_ok());
        assert!(matches!(
            GitLab::for_host("evil.invalid/x", "tok"),
            Err(ForgeError::InvalidInput("host"))
        ));
        assert!(matches!(
            GitLab::for_host("a@b", "tok"),
            Err(ForgeError::InvalidInput("host"))
        ));
        for bad in ["", "a b", "a\nb"] {
            assert!(matches!(
                GitLab::for_host("gitlab.example.invalid", bad),
                Err(ForgeError::InvalidInput("token"))
            ));
        }
    }
}
