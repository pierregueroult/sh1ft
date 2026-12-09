//! Wire types. Unknown fields are ignored, missing optional fields default.

use serde::Deserialize;

/// Reply to `hello`.
#[derive(Debug, Clone, Deserialize)]
pub struct Hello {
    pub generation: u64,
    pub version: String,
    #[serde(default)]
    pub features: Vec<String>,
    #[serde(default)]
    pub methods: Vec<String>,
}

/// Reply to `server.status`.
#[derive(Debug, Clone, Deserialize)]
pub struct ServerStatus {
    pub version: String,
    pub pid: u32,
    #[serde(default)]
    pub live: usize,
    #[serde(default)]
    pub finished: usize,
}

/// Parameters of `terminal.run`. Labels go out as an object.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct RunRequest {
    pub argv: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<std::path::PathBuf>,
    pub env: std::collections::BTreeMap<String, String>,
    pub labels: std::collections::BTreeMap<String, String>,
    pub keep: bool,
}

/// Parameters of `terminal.attach`.
#[derive(Debug, Clone, serde::Serialize)]
pub struct AttachRequest {
    pub terminal: String,
    pub cols: u16,
    pub rows: u16,
    pub history: u32,
}

/// A terminal record, as `terminal.list`, `terminal.run` and events give it.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct TerminalInfo {
    pub address: String,
    pub name: Option<String>,
    pub labels: std::collections::BTreeMap<String, String>,
    pub state: String,
    pub title: String,
    pub cwd: Option<std::path::PathBuf>,
    pub cols: u16,
    pub rows: u16,
    pub status: Option<Status>,
    /// When the status word last changed, ms since the epoch.
    pub status_ms: Option<u64>,
    pub turn: u64,
    /// The program's pid; none while a kept terminal waits for its new shell.
    pub pid: Option<u32>,
    pub exit_code: Option<i32>,
    pub reason: Option<String>,
    pub foreground: Option<Foreground>,
}

/// An OSC 7501 program status report.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Status {
    pub state: String,
    pub kind: Option<String>,
    pub app: String,
    pub title: String,
    pub msg: String,
}

/// The terminal's foreground process.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Foreground {
    pub pid: i32,
    pub name: String,
    pub argv: Vec<String>,
    pub cwd: String,
}

#[derive(Deserialize)]
pub(crate) struct ListReply {
    pub terminals: Vec<TerminalInfo>,
}

#[derive(Deserialize)]
pub(crate) struct AttachReply {
    pub channel: u32,
    #[serde(default)]
    pub automatic_input: bool,
}
