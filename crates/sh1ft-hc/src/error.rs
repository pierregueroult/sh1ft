use std::io;

#[derive(Debug, thiserror::Error)]
pub enum HcError {
    #[error("herdr-core i/o: {0}")]
    Io(#[from] io::Error),
    #[error("herdr-core protocol: {0}")]
    Protocol(String),
    #[error("herdr-core {kind}: {message}")]
    Rpc {
        kind: String,
        message: String,
        hint: String,
    },
    #[error("herdr-core connection closed")]
    Closed,
    /// Seconds waited, as shown.
    #[error("the core did not answer in {0} s")]
    Timeout(String),
}

impl HcError {
    /// Builds an error from a JSON-RPC `error` object (`{code, message, data: {kind, hint}}`).
    pub(crate) fn from_rpc(error: &serde_json::Value) -> HcError {
        let text = |v: &serde_json::Value| v.as_str().unwrap_or_default().to_owned();
        let kind = error["data"]["kind"]
            .as_str()
            .unwrap_or("internal")
            .to_owned();
        HcError::Rpc {
            kind,
            message: text(&error["message"]),
            hint: text(&error["data"]["hint"]),
        }
    }
}
