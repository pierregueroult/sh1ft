use std::fmt;

/// Why a browser command failed. `Display` is the one-line reason the CLI prints.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrowserError {
    /// Chromium answered the command with a protocol error.
    Protocol { code: i64, message: String },
    /// The pipe to Chromium closed: the browser ended or crashed.
    Closed,
    /// Nothing came in time; names what was waited for.
    Timeout(String),
    /// Chromium could not be found or started.
    Launch(String),
    /// The command was refused before reaching Chromium.
    Refused(String),
    /// Chromium could not load the page: `reason` is its `errorText` (`net::ERR_...`).
    Navigation { url: String, reason: String },
    /// The owner has taken control of the browser: agent commands that act on the page fail.
    OwnerHasControl,
}

impl fmt::Display for BrowserError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Protocol { code, message } => {
                write!(f, "the browser refused: {message} ({code})")
            }
            Self::Closed => f.write_str("the browser has closed"),
            Self::Timeout(what) => write!(f, "timed out waiting for {what}"),
            Self::Launch(reason) => write!(f, "could not start the browser: {reason}"),
            Self::Refused(reason) => write!(f, "refused: {reason}"),
            Self::Navigation { url, reason } => write!(f, "could not load {url}: {reason}"),
            Self::OwnerHasControl => f.write_str("the owner has taken control of the browser"),
        }
    }
}

impl std::error::Error for BrowserError {}
