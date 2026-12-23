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
    /// `request <n>` named a request the task's log does not keep; `kept` is the range it does.
    UnknownRequest {
        asked: u64,
        kept: Option<(u64, u64)>,
    },
    /// A reference no element of the page carries any more (removed, renamed, another
    /// document, another browser).
    StaleRef { reference: String },
    /// No element matches the target; `hint` says where else to look.
    NoMatch {
        target: String,
        hint: Option<String>,
    },
    /// Several elements match the target; `detail` is Playwright's message, which lists them
    /// (more than a line, so out of the one-line reason).
    StrictMode {
        target: String,
        count: u64,
        detail: String,
    },
    /// The page's script threw: its message.
    Eval(String),
    /// The task has no browser to read from.
    NoBrowser,
    /// The page navigated during the command, which read nothing of the new document.
    Navigated,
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
            Self::UnknownRequest {
                asked,
                kept: Some((first, last)),
            } => write!(f, "unknown request {asked} (kept: {first} to {last})"),
            Self::UnknownRequest { asked, kept: None } => {
                write!(f, "unknown request {asked} (no request is kept)")
            }
            Self::StaleRef { reference } => {
                write!(
                    f,
                    "{reference} is not in the page any more: take a new snapshot"
                )
            }
            Self::NoMatch { target, hint: None } => write!(f, "no element matches {target}"),
            Self::NoMatch {
                target,
                hint: Some(hint),
            } => write!(f, "no element matches {target}: {hint}"),
            Self::StrictMode { target, count, .. } => {
                write!(f, "{target} matches {count} elements")
            }
            Self::Eval(message) => write!(f, "the script threw: {message}"),
            Self::NoBrowser => f.write_str("the task has no browser"),
            Self::Navigated => f.write_str("the page navigated during the command: run it again"),
        }
    }
}

impl std::error::Error for BrowserError {}
