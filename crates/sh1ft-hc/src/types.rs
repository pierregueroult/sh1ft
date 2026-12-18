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
    /// Parent terminal; the core defaults to the caller's own terminal.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// Keep it running when its parent's program ends.
    #[serde(skip_serializing_if = "is_false")]
    pub outlive_parent: bool,
    /// Remove it right after it exits.
    #[serde(skip_serializing_if = "is_false")]
    pub rm: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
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
    /// The program and arguments it was started with.
    pub argv: Vec<String>,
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
    /// The terminal that started it, set once at start.
    pub parent: Option<String>,
    /// When it started, ms since the epoch.
    pub created_ms: Option<u64>,
    /// When its program ended, ms since the epoch.
    pub finished_ms: Option<u64>,
    /// It ends when its parent's program ends (started with a parent, without
    /// `outlive_parent`).
    pub die_with_parent: bool,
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
pub(crate) struct ReadReply {
    pub text: String,
}

#[derive(Deserialize)]
pub(crate) struct AttachReply {
    pub channel: u32,
    #[serde(default)]
    pub automatic_input: bool,
}

/// Reply to `terminal.wait`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct WaitResult {
    /// False on timeout: a check-in, the terminal is still running.
    pub ended: bool,
    /// The word the program reported, current on timeout.
    pub status: Option<String>,
    /// Why the wait ended: status, exit, output, timeout, message...
    pub reason: String,
    pub exit_code: Option<i32>,
}

/// How a wait on a terminal ended, with the text it left on screen.
#[derive(Debug, Clone, PartialEq)]
pub struct WaitOutcome {
    /// True when the wait checked in with the terminal still working.
    pub working: bool,
    /// Why the wait ended (`exit`, `output`...); the status word instead when a status ended
    /// it (`idle`, `done`, `blocked`, `error`), or on a check-in the word it reports now.
    pub state: String,
    pub exit_code: Option<i32>,
    pub output: String,
}

impl WaitOutcome {
    pub(crate) fn new(result: WaitResult, output: String) -> Self {
        Self {
            working: !result.ended,
            state: if !result.ended || result.reason == "status" {
                result.status.unwrap_or(result.reason)
            } else {
                result.reason
            },
            exit_code: result.exit_code,
            output,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn terminal_info_reads_its_parent() {
        let child: TerminalInfo =
            serde_json::from_value(json!({"address": "t4", "state": "live", "parent": "t1"}))
                .unwrap();
        assert_eq!(child.parent.as_deref(), Some("t1"));
        assert!(!child.die_with_parent, "absent: false");
        let root: TerminalInfo =
            serde_json::from_value(json!({"address": "t1", "state": "live"})).unwrap();
        assert_eq!(root.parent, None);
        let ending: TerminalInfo = serde_json::from_value(
            json!({"address": "t5", "state": "live", "parent": "t1", "die_with_parent": true}),
        )
        .unwrap();
        assert!(ending.die_with_parent);
    }

    #[test]
    fn run_request_sends_parent_only_when_set() {
        let set = serde_json::to_value(RunRequest {
            parent: Some("t1".into()),
            rm: true,
            ..Default::default()
        })
        .unwrap();
        assert_eq!(set["parent"], "t1");
        assert_eq!(set["rm"], true);
        assert!(set.get("outlive_parent").is_none());
        let default = serde_json::to_value(RunRequest::default()).unwrap();
        for key in ["parent", "outlive_parent", "rm"] {
            assert!(default.get(key).is_none(), "{key} must be left out");
        }
    }

    #[test]
    fn wait_outcome_reads_the_core_reply() {
        let result: WaitResult = serde_json::from_value(json!({
            "terminal": "t4", "ended": true, "reason": "exit", "turn": 0,
            "exit_code": 3, "children": []
        }))
        .unwrap();
        let outcome = WaitOutcome::new(result, "done\n".into());
        assert_eq!(
            outcome,
            WaitOutcome {
                working: false,
                state: "exit".into(),
                exit_code: Some(3),
                output: "done\n".into(),
            }
        );
        let check_in: WaitResult = serde_json::from_value(json!({
            "terminal": "t4", "ended": false, "reason": "timeout", "status": "working",
            "turn": 1, "children": []
        }))
        .unwrap();
        let outcome = WaitOutcome::new(check_in, String::new());
        assert!(outcome.working);
        assert_eq!(outcome.state, "working");
        let stale: WaitResult = serde_json::from_value(json!({
            "terminal": "t4", "ended": true, "reason": "exit", "status": "working",
            "turn": 1, "children": []
        }))
        .unwrap();
        let outcome = WaitOutcome::new(stale, String::new());
        assert!(!outcome.working);
        assert_eq!(outcome.state, "exit");
    }

    #[test]
    fn a_wait_ended_by_a_status_gives_the_word() {
        let stopped: WaitResult = serde_json::from_value(json!({
            "terminal": "t4", "ended": true, "reason": "status", "status": "blocked",
            "turn": 2, "children": []
        }))
        .unwrap();
        let outcome = WaitOutcome::new(stopped, String::new());
        assert!(!outcome.working);
        assert_eq!(outcome.state, "blocked");
        let wordless: WaitResult = serde_json::from_value(json!({
            "terminal": "t4", "ended": true, "reason": "status", "turn": 2, "children": []
        }))
        .unwrap();
        assert_eq!(WaitOutcome::new(wordless, String::new()).state, "status");
    }
}
