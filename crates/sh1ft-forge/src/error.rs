use std::fmt;

/// Failure talking to a forge or to the token store.
///
/// Neither `Display` nor `Debug` can carry a token: variants hold only
/// status codes and fixed or caller-supplied non-secret text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ForgeError {
    /// The caller passed an unusable value (empty project, control characters...).
    InvalidInput(&'static str),
    /// The server answered with an error status.
    Status(u16),
    /// The server refused with a 4xx and a `message`, already sanitized
    /// (control characters stripped, token redacted, at most 200 characters).
    Rejected(u16, String),
    /// The server answered with a redirect, which is never followed.
    Redirect(u16),
    /// The request did not complete in time.
    Timeout,
    /// The connection could not be made or broke.
    Network,
    /// The response body was larger than the cap.
    TooLarge,
    /// The response was not the expected JSON.
    BadResponse,
    /// The token store failed.
    Store(String),
}

impl fmt::Display for ForgeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidInput(what) => write!(f, "invalid input: {what}"),
            Self::Rejected(code, msg) => write!(f, "GitLab rejected the request ({code}): {msg}"),
            Self::Status(401) => write!(f, "GitLab rejected the token (401)"),
            Self::Status(403) => write!(f, "GitLab refused the request (403)"),
            Self::Status(404) => write!(f, "project or resource not found (404)"),
            Self::Status(code) => write!(f, "GitLab answered with status {code}"),
            Self::Redirect(code) => {
                write!(
                    f,
                    "GitLab redirected the request ({code}); redirects are not followed"
                )
            }
            Self::Timeout => write!(f, "GitLab did not answer in time"),
            Self::Network => write!(f, "could not reach GitLab"),
            Self::TooLarge => write!(f, "GitLab response is too large"),
            Self::BadResponse => write!(f, "unexpected GitLab response"),
            Self::Store(msg) => write!(f, "token store error: {msg}"),
        }
    }
}

impl std::error::Error for ForgeError {}
