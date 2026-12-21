use std::fmt;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Version of the wire protocol, checked on every request.
pub const PROTOCOL_VERSION: u32 = 1;
/// Environment variable holding the socket path, set in every terminal.
pub const ENV_SOCKET: &str = "SH1FT_SOCKET";
/// Environment variable holding the access token, set in every terminal.
pub const ENV_TOKEN: &str = "SH1FT_TOKEN";

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct Request {
    pub version: u32,
    pub token: String,
    #[serde(flatten)]
    pub call: Call,
}

/// The token stands for a pane: it never shows in a log or a panic message.
impl fmt::Debug for Request {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Request")
            .field("version", &self.version)
            .field("token", &"<redacted>")
            .field("call", &self.call)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "method", content = "params")]
pub enum Call {
    #[serde(rename = "hello")]
    Hello,
    #[serde(rename = "diff.show")]
    DiffShow { cwd: PathBuf },
    #[serde(rename = "diff.get")]
    DiffGet { cwd: PathBuf },
    #[serde(rename = "mr.open")]
    MrOpen {
        cwd: PathBuf,
        title: Option<String>,
        description: Option<String>,
        draft: bool,
    },
    /// Starts a child terminal of the caller running `argv` in `cwd`; `pane` opens it beside
    /// the caller, `rm` removes it from the core once it exits, `outlive` keeps it running
    /// when the caller's program ends, `wait` answers once it stops working.
    #[serde(rename = "child.run")]
    Run {
        cwd: PathBuf,
        argv: Vec<String>,
        name: Option<String>,
        pane: bool,
        rm: bool,
        outlive: bool,
        wait: bool,
    },
    /// The caller's descendants, finished ones included.
    #[serde(rename = "child.ls")]
    Ls,
    /// A child's screen plus `lines` of history. `child` is an address or a name, here and
    /// below: only a descendant of the caller is accepted.
    #[serde(rename = "child.read")]
    Read { child: String, lines: u32 },
    /// Answers once the child stops working, or checks in while it still works.
    #[serde(rename = "child.wait")]
    Wait { child: String },
    /// Pastes `text` into the child and presses Enter.
    #[serde(rename = "child.send")]
    Send { child: String, text: String },
    /// Stops the child's current turn without ending it.
    #[serde(rename = "child.interrupt")]
    Interrupt { child: String },
    /// Ends the child.
    #[serde(rename = "child.stop")]
    Stop { child: String },
    /// A command on the browser of the caller's task.
    #[serde(rename = "browser")]
    Browser {
        #[serde(flatten)]
        command: BrowserCommand,
    },
}

/// What a `browser` call does, on the caller's task's browser.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "command", rename_all = "snake_case")]
pub enum BrowserCommand {
    /// Ends the browser and deletes its profile.
    Close,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct Response {
    pub result: Option<serde_json::Value>,
    pub error: Option<ApiError>,
}

impl Response {
    /// A reply carrying `result`; one that does not serialize is an `Internal` error.
    pub fn success(result: impl Serialize) -> Response {
        match serde_json::to_value(result) {
            Ok(value) => Response {
                result: Some(value),
                error: None,
            },
            Err(error) => Response::failure(ErrorCode::Internal, error.to_string()),
        }
    }

    /// A refusal: `message` states the rule that refused.
    pub fn failure(code: ErrorCode, message: impl Into<String>) -> Response {
        Response {
            result: None,
            error: Some(ApiError {
                code,
                message: message.into(),
            }),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct ApiError {
    pub code: ErrorCode,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    Unauthorized,
    BadRequest,
    VersionMismatch,
    NotInRepo,
    DetachedHead,
    OutsideTask,
    DefaultBranch,
    NoDefaultBranch,
    NoOrigin,
    NoForgeToken,
    UncommittedChanges,
    Busy,
    Git,
    Forge,
    /// The terminal named is not a descendant of the caller (or is unknown).
    NotAChild,
    Internal,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct HelloResult {
    pub version: u32,
    pub terminal: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct DiffShowResult {
    pub opened: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct DiffGetResult {
    pub unified: String,
    pub files: Vec<FileStat>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct FileStat {
    pub path: String,
    pub added: u32,
    pub removed: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct MrOpenResult {
    pub url: String,
    /// Whether this call created it (`false`: one was open already).
    pub created: bool,
    /// Where it lives, `host/project/path`, read from `origin`: the agent controls `origin`, so
    /// the URL is always shown with it.
    pub project: String,
}

/// A child terminal, as `child.run` and `child.ls` give it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct ChildInfo {
    pub address: String,
    pub name: Option<String>,
    /// An agent, not a plain command.
    pub agent: bool,
    /// The status word it reports (`working`, `idle`, `done`, `blocked`, `error`...) while it
    /// runs, else `running`; `finished` once its program ended, whatever it last reported.
    pub state: String,
    pub exit_code: Option<i32>,
    /// The terminal that started it.
    pub parent: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct RunResult {
    pub child: ChildInfo,
    /// How the wait ended, when the run asked to wait. `None` with a wait asked: the child
    /// started but the wait could not finish; `child.wait` it again.
    pub wait: Option<WaitReply>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct LsResult {
    pub children: Vec<ChildInfo>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct ReadResult {
    pub text: String,
}

/// How a wait on a child ended, with the text it left on screen.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct WaitReply {
    /// True when the wait checked in with the child still working: wait again.
    pub working: bool,
    /// The status word it stopped on (`idle`, `done`, `blocked`, `error`...), `exit` when its
    /// program ended, or on a check-in the word it reports now.
    pub state: String,
    pub exit_code: Option<i32>,
    pub output: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    const MR_OPEN_JSON: &str = r#"{"version":1,"token":"t","method":"mr.open","params":{"cwd":"/r","title":null,"description":null,"draft":false}}"#;

    #[test]
    fn request_wire_shape() {
        let request = Request {
            version: PROTOCOL_VERSION,
            token: "t".into(),
            call: Call::MrOpen {
                cwd: "/r".into(),
                title: None,
                description: None,
                draft: false,
            },
        };
        assert_eq!(serde_json::to_string(&request).unwrap(), MR_OPEN_JSON);
        let parsed: Request = serde_json::from_str(MR_OPEN_JSON).unwrap();
        assert_eq!(parsed, request);
    }

    #[test]
    fn hello_has_no_params() {
        let request = Request {
            version: 1,
            token: "t".into(),
            call: Call::Hello,
        };
        let json = serde_json::to_string(&request).unwrap();
        assert_eq!(json, r#"{"version":1,"token":"t","method":"hello"}"#);
        assert_eq!(serde_json::from_str::<Request>(&json).unwrap(), request);
    }

    #[test]
    fn debug_hides_the_token() {
        let request = Request {
            version: 1,
            token: "s3cr3t-token".into(),
            call: Call::Hello,
        };
        let shown = format!("{request:?}");
        assert!(!shown.contains("s3cr3t-token"), "{shown}");
        assert!(shown.contains("Hello"), "{shown}");
    }

    #[test]
    fn success_and_failure_shapes() {
        let ok = Response::success(HelloResult {
            version: 1,
            terminal: "t1".into(),
        });
        assert_eq!(
            serde_json::to_string(&ok).unwrap(),
            r#"{"result":{"version":1,"terminal":"t1"},"error":null}"#
        );
        let refused = Response::failure(ErrorCode::Unauthorized, "unknown token");
        assert_eq!(
            serde_json::to_string(&refused).unwrap(),
            r#"{"result":null,"error":{"code":"unauthorized","message":"unknown token"}}"#
        );
    }

    #[test]
    fn error_code_is_snake_case() {
        let json = serde_json::to_string(&ErrorCode::NoForgeToken).unwrap();
        assert_eq!(json, r#""no_forge_token""#);
        let json = serde_json::to_string(&ErrorCode::NotAChild).unwrap();
        assert_eq!(json, r#""not_a_child""#);
    }

    /// `call` sent with token `t`, as `json`, and read back.
    fn round_trip(call: Call, json: &str) {
        let request = Request {
            version: PROTOCOL_VERSION,
            token: "t".into(),
            call,
        };
        assert_eq!(serde_json::to_string(&request).unwrap(), json);
        assert_eq!(serde_json::from_str::<Request>(json).unwrap(), request);
    }

    #[test]
    fn child_calls_wire_shape() {
        round_trip(
            Call::Run {
                cwd: "/r".into(),
                argv: vec!["pnpm".into(), "dev".into()],
                name: Some("web".into()),
                pane: true,
                rm: false,
                outlive: true,
                wait: false,
            },
            r#"{"version":1,"token":"t","method":"child.run","params":{"cwd":"/r","argv":["pnpm","dev"],"name":"web","pane":true,"rm":false,"outlive":true,"wait":false}}"#,
        );
        round_trip(Call::Ls, r#"{"version":1,"token":"t","method":"child.ls"}"#);
        round_trip(
            Call::Read {
                child: "web".into(),
                lines: 200,
            },
            r#"{"version":1,"token":"t","method":"child.read","params":{"child":"web","lines":200}}"#,
        );
        round_trip(
            Call::Wait { child: "t4".into() },
            r#"{"version":1,"token":"t","method":"child.wait","params":{"child":"t4"}}"#,
        );
        round_trip(
            Call::Send {
                child: "t4".into(),
                text: "go on".into(),
            },
            r#"{"version":1,"token":"t","method":"child.send","params":{"child":"t4","text":"go on"}}"#,
        );
        round_trip(
            Call::Interrupt { child: "t4".into() },
            r#"{"version":1,"token":"t","method":"child.interrupt","params":{"child":"t4"}}"#,
        );
        round_trip(
            Call::Stop { child: "t4".into() },
            r#"{"version":1,"token":"t","method":"child.stop","params":{"child":"t4"}}"#,
        );
    }

    #[test]
    fn browser_close_round_trips() {
        round_trip(
            Call::Browser {
                command: BrowserCommand::Close,
            },
            r#"{"version":1,"token":"t","method":"browser","params":{"command":"close"}}"#,
        );
    }

    #[test]
    fn child_results_wire_shape() {
        let child = ChildInfo {
            address: "t4".into(),
            name: Some("web".into()),
            agent: false,
            state: "running".into(),
            exit_code: None,
            parent: "t1".into(),
        };
        let run = RunResult {
            child: child.clone(),
            wait: Some(WaitReply {
                working: false,
                state: "exit".into(),
                exit_code: Some(0),
                output: "ok\n".into(),
            }),
        };
        let json = r#"{"child":{"address":"t4","name":"web","agent":false,"state":"running","exit_code":null,"parent":"t1"},"wait":{"working":false,"state":"exit","exit_code":0,"output":"ok\n"}}"#;
        assert_eq!(serde_json::to_string(&run).unwrap(), json);
        assert_eq!(serde_json::from_str::<RunResult>(json).unwrap(), run);
        let ls = LsResult {
            children: vec![child],
        };
        let back: LsResult = serde_json::from_str(&serde_json::to_string(&ls).unwrap()).unwrap();
        assert_eq!(back, ls);
        assert_eq!(
            serde_json::to_string(&ReadResult { text: "a".into() }).unwrap(),
            r#"{"text":"a"}"#
        );
    }
}
