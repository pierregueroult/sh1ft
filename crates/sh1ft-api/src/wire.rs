use std::fmt;
use std::path::PathBuf;
use std::time::Duration;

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
    /// A command on the browser of the caller's task. `intent` is what the agent is trying to
    /// do, shown to the owner; `timeout_ms` bounds the wait on the page ([`BROWSER_TIMEOUT_MS`]
    /// when `None`, at most [`BROWSER_TIMEOUT_MAX_MS`]).
    #[serde(rename = "browser")]
    Browser {
        #[serde(flatten)]
        command: BrowserCommand,
        intent: Option<String>,
        timeout_ms: Option<u64>,
    },
}

/// The levels `console` takes, from the most severe: it prints the entries at the level given
/// or above.
pub const CONSOLE_LEVELS: [&str; 4] = ["error", "warning", "info", "debug"];

/// How long a `browser` call waits on its page without `timeout_ms`.
pub const BROWSER_TIMEOUT_MS: u64 = 10_000;
/// The longest `timeout_ms` a `browser` call accepts.
pub const BROWSER_TIMEOUT_MAX_MS: u64 = 600_000;
/// How long a task's browser may take to come up before a command runs on it, on top of the
/// command's budget: the end of its previous Chromium (12 s at most), then its start (20 s at
/// most).
pub const BROWSER_START: Duration = Duration::from_secs(32);
/// `open` and `goto` retry a refused connection this long before their own timeout.
const BROWSER_RETRY: Duration = Duration::from_secs(30);

/// What a `browser` call does, on the caller's task's browser.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "command", rename_all = "snake_case")]
pub enum BrowserCommand {
    /// Starts the browser if needed, then goes to `url` when given.
    Open {
        url: Option<String>,
    },
    /// Goes to `url`, retrying a refused connection, then waits for `load`.
    Goto {
        url: String,
    },
    Reload,
    GoBack,
    GoForward,
    /// Ends the browser and deletes its profile.
    Close,
    /// A PNG of the viewport, of the whole page, or of `target`'s element; `filename` is
    /// absolute, else the file goes to the task's files folder.
    Screenshot {
        full_page: bool,
        filename: Option<PathBuf>,
        #[serde(default)]
        target: Option<String>,
    },
    /// The viewport's new size in CSS pixels.
    Resize {
        width: u32,
        height: u32,
    },
    /// Playwright's aria snapshot of the page, or of `target`'s element, `depth` levels deep;
    /// written whole to `filename` (absolute), else to the task's files folder.
    Snapshot {
        target: Option<String>,
        depth: Option<u32>,
        filename: Option<PathBuf>,
    },
    /// The lines of a full snapshot that hold `text`, with their ancestors.
    Find {
        text: String,
    },
    /// The console since the last navigation (`all`: since the browser started), at `level`
    /// (`error`, `warning`, `info`, `debug`) or above; `clear` empties it once printed.
    Console {
        level: Option<String>,
        all: bool,
        clear: bool,
    },
    /// The requests since the last navigation (`all`: since the browser started), whose URL
    /// holds `filter`; successful static resources only with `static_too`.
    Requests {
        filter: Option<String>,
        static_too: bool,
        all: bool,
        clear: bool,
    },
    /// Request `n` of the task's log, with its headers and bodies.
    Request {
        n: u64,
    },
    /// The value of `js`, an expression or a function of `target`'s element, in the page.
    Eval {
        js: String,
        target: Option<String>,
    },
    /// The reference, printed by the command itself: the app never answers it.
    Help,
}

impl BrowserCommand {
    /// The longest the app works on this command with `timeout_ms`: the timeout, plus the
    /// retry of a refused connection for `open` and `goto`. A close waits on Chromium, at
    /// least the default timeout, whatever it is given.
    pub fn budget(&self, timeout_ms: Option<u64>) -> Duration {
        let timeout = Duration::from_millis(timeout_ms.unwrap_or(BROWSER_TIMEOUT_MS));
        match self {
            BrowserCommand::Open { .. } | BrowserCommand::Goto { .. } => timeout + BROWSER_RETRY,
            BrowserCommand::Close => timeout.max(Duration::from_millis(BROWSER_TIMEOUT_MS)),
            _ => timeout,
        }
    }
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
                detail: None,
            }),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct ApiError {
    pub code: ErrorCode,
    /// One line: the rule that refused, or what failed.
    pub message: String,
    /// More than a line, printed after the message: the list a `strict_mode` names, the
    /// snapshot a `stale_ref` carries, a browser command's bug line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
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
    /// The owner has taken control of the task's browser: commands that act on the page fail
    /// at once with this code until it is given back.
    OwnerHasControl,
    /// The task's browser ended under the call (its task closed, sh1ft quits, Chromium died).
    BrowserClosed,
    /// A reference no element of the page carries any more: the detail is a new snapshot.
    StaleRef,
    /// No element matches the target.
    NoMatch,
    /// Several elements match the target: the detail lists them.
    StrictMode,
    /// The page's script threw.
    EvalError,
    /// `request <n>` names a request the task's log does not keep.
    UnknownRequest,
    /// The task has no browser to read the console or the requests of.
    NoBrowser,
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

/// Where the task's page is after a `browser` command.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct BrowserResult {
    pub url: String,
    pub title: String,
    /// The file the command wrote (a screenshot).
    pub file: Option<PathBuf>,
    /// The browser was started again on its kept profile since the previous answer.
    pub restarted: bool,
    /// The messages of the page dialogs dismissed since the previous answer, at most 16.
    #[serde(default)]
    pub dismissed_dialogs: Vec<String>,
    /// How many more were dismissed beyond those.
    #[serde(default)]
    pub more_dialogs: usize,
    /// What the command printed of the page (a snapshot, a log, a value), already cut.
    #[serde(default)]
    pub text: Option<String>,
    /// What went wrong in the page since the task's previous command.
    #[serde(default)]
    pub new: BugCounts,
}

/// The bugs a task's page had since its previous browser command, whichever pane sent it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct BugCounts {
    pub console_errors: u32,
    pub console_warnings: u32,
    pub exceptions: u32,
    pub failed_requests: u32,
    pub dialogs: u32,
}

impl BugCounts {
    /// `New since last command: 1 console error, 1 failed request (run sh1ft browser console,
    /// requests)`, naming the commands that show them; `None` when nothing is new.
    pub fn line(&self) -> Option<String> {
        let counts = [
            (self.console_errors, "console error", "console errors"),
            (self.console_warnings, "console warning", "console warnings"),
            (self.exceptions, "uncaught exception", "uncaught exceptions"),
            (self.failed_requests, "failed request", "failed requests"),
            (self.dialogs, "dialog dismissed", "dialogs dismissed"),
        ];
        let said: Vec<String> = counts
            .iter()
            .filter(|(n, _, _)| *n > 0)
            .map(|&(n, one, many)| format!("{n} {}", if n == 1 { one } else { many }))
            .collect();
        if said.is_empty() {
            return None;
        }
        let console = self.console_errors + self.console_warnings + self.exceptions > 0;
        let run: Vec<&str> = [(console, "console"), (self.failed_requests > 0, "requests")]
            .into_iter()
            .filter_map(|(shown, command)| shown.then_some(command))
            .collect();
        let hint = if run.is_empty() {
            String::new()
        } else {
            format!(" (run sh1ft browser {})", run.join(", "))
        };
        Some(format!("New since last command: {}{hint}", said.join(", ")))
    }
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
                intent: None,
                timeout_ms: None,
            },
            r#"{"version":1,"token":"t","method":"browser","params":{"command":"close","intent":null,"timeout_ms":null}}"#,
        );
    }

    /// `command` with an intent and a timeout, as `params` (its fields before them).
    fn browser_round_trip(command: BrowserCommand, params: &str) {
        let json = format!(
            r#"{{"version":1,"token":"t","method":"browser","params":{{{params}"intent":"check the rooms","timeout_ms":2500}}}}"#
        );
        round_trip(
            Call::Browser {
                command,
                intent: Some("check the rooms".into()),
                timeout_ms: Some(2500),
            },
            &json,
        );
    }

    #[test]
    fn every_browser_command_round_trips() {
        browser_round_trip(
            BrowserCommand::Open { url: None },
            r#""command":"open","url":null,"#,
        );
        browser_round_trip(
            BrowserCommand::Open {
                url: Some("http://localhost:3000/".into()),
            },
            r#""command":"open","url":"http://localhost:3000/","#,
        );
        browser_round_trip(
            BrowserCommand::Goto {
                url: "http://localhost:3000/login".into(),
            },
            r#""command":"goto","url":"http://localhost:3000/login","#,
        );
        browser_round_trip(BrowserCommand::Reload, r#""command":"reload","#);
        browser_round_trip(BrowserCommand::GoBack, r#""command":"go_back","#);
        browser_round_trip(BrowserCommand::GoForward, r#""command":"go_forward","#);
        browser_round_trip(BrowserCommand::Close, r#""command":"close","#);
        browser_round_trip(
            BrowserCommand::Screenshot {
                full_page: true,
                filename: Some("/r/shot.png".into()),
                target: None,
            },
            r#""command":"screenshot","full_page":true,"filename":"/r/shot.png","target":null,"#,
        );
        browser_round_trip(
            BrowserCommand::Screenshot {
                full_page: false,
                filename: None,
                target: None,
            },
            r#""command":"screenshot","full_page":false,"filename":null,"target":null,"#,
        );
        browser_round_trip(
            BrowserCommand::Resize {
                width: 390,
                height: 844,
            },
            r#""command":"resize","width":390,"height":844,"#,
        );
        browser_round_trip(BrowserCommand::Help, r#""command":"help","#);
    }

    #[test]
    fn browser_codes_and_result_wire_shape() {
        assert_eq!(
            serde_json::to_string(&ErrorCode::OwnerHasControl).unwrap(),
            r#""owner_has_control""#
        );
        assert_eq!(
            serde_json::to_string(&ErrorCode::BrowserClosed).unwrap(),
            r#""browser_closed""#
        );
        let result = BrowserResult {
            url: "http://localhost:3000/".into(),
            title: "Brumelonde".into(),
            file: Some("/r/screenshot-1.png".into()),
            restarted: true,
            dismissed_dialogs: vec!["Bienvenue".into()],
            more_dialogs: 0,
            text: None,
            new: BugCounts::default(),
        };
        let json = r#"{"url":"http://localhost:3000/","title":"Brumelonde","file":"/r/screenshot-1.png","restarted":true,"dismissed_dialogs":["Bienvenue"],"more_dialogs":0,"text":null,"new":{"console_errors":0,"console_warnings":0,"exceptions":0,"failed_requests":0,"dialogs":0}}"#;
        assert_eq!(serde_json::to_string(&result).unwrap(), json);
        assert_eq!(serde_json::from_str::<BrowserResult>(json).unwrap(), result);
        let bare = r#"{"url":"u","title":"t","file":null,"restarted":false}"#;
        let bare = serde_json::from_str::<BrowserResult>(bare).unwrap();
        assert!(bare.dismissed_dialogs.is_empty());
        assert_eq!(bare.more_dialogs, 0);
        assert_eq!(bare.text, None);
        assert_eq!(bare.new, BugCounts::default());
    }

    #[test]
    fn the_bug_line_reads_as_the_spec_shows() {
        assert_eq!(BugCounts::default().line(), None);
        let spec = BugCounts {
            console_errors: 1,
            failed_requests: 1,
            ..BugCounts::default()
        };
        assert_eq!(
            spec.line().as_deref(),
            Some(
                "New since last command: 1 console error, 1 failed request \
                 (run sh1ft browser console, requests)"
            )
        );
        let many = BugCounts {
            console_errors: 2,
            console_warnings: 3,
            exceptions: 2,
            failed_requests: 0,
            dialogs: 2,
        };
        assert_eq!(
            many.line().as_deref(),
            Some(
                "New since last command: 2 console errors, 3 console warnings, \
                 2 uncaught exceptions, 2 dialogs dismissed (run sh1ft browser console)"
            )
        );
        let one_of_each = BugCounts {
            console_errors: 0,
            console_warnings: 1,
            exceptions: 1,
            failed_requests: 2,
            dialogs: 1,
        };
        assert_eq!(
            one_of_each.line().as_deref(),
            Some(
                "New since last command: 1 console warning, 1 uncaught exception, \
                 2 failed requests, 1 dialog dismissed (run sh1ft browser console, requests)"
            )
        );
        let requests_only = BugCounts {
            failed_requests: 1,
            ..BugCounts::default()
        };
        assert!(
            requests_only
                .line()
                .is_some_and(|l| l.ends_with("(run sh1ft browser requests)"))
        );
        let dialogs_only = BugCounts {
            dialogs: 1,
            ..BugCounts::default()
        };
        assert_eq!(
            dialogs_only.line().as_deref(),
            Some("New since last command: 1 dialog dismissed")
        );
    }

    #[test]
    fn step_2_commands_round_trip() {
        browser_round_trip(
            BrowserCommand::Snapshot {
                target: Some("e5".into()),
                depth: Some(3),
                filename: Some("/r/page.yml".into()),
            },
            r#""command":"snapshot","target":"e5","depth":3,"filename":"/r/page.yml","#,
        );
        browser_round_trip(
            BrowserCommand::Snapshot {
                target: None,
                depth: None,
                filename: None,
            },
            r#""command":"snapshot","target":null,"depth":null,"filename":null,"#,
        );
        browser_round_trip(
            BrowserCommand::Find {
                text: "Réserver".into(),
            },
            r#""command":"find","text":"Réserver","#,
        );
        browser_round_trip(
            BrowserCommand::Console {
                level: Some("error".into()),
                all: true,
                clear: false,
            },
            r#""command":"console","level":"error","all":true,"clear":false,"#,
        );
        browser_round_trip(
            BrowserCommand::Requests {
                filter: Some("/api/".into()),
                static_too: true,
                all: false,
                clear: true,
            },
            r#""command":"requests","filter":"/api/","static_too":true,"all":false,"clear":true,"#,
        );
        browser_round_trip(
            BrowserCommand::Request { n: 12 },
            r#""command":"request","n":12,"#,
        );
        browser_round_trip(
            BrowserCommand::Eval {
                js: "document.title".into(),
                target: Some("getByRole('button')".into()),
            },
            r#""command":"eval","js":"document.title","target":"getByRole('button')","#,
        );
        browser_round_trip(
            BrowserCommand::Screenshot {
                full_page: false,
                filename: None,
                target: Some("f1e4".into()),
            },
            r#""command":"screenshot","full_page":false,"filename":null,"target":"f1e4","#,
        );
    }

    /// A step 1 command line, without `target`, still reads.
    #[test]
    fn a_screenshot_without_target_still_parses() {
        let old = r#"{"version":1,"token":"t","method":"browser","params":{"command":"screenshot","full_page":true,"filename":null,"intent":null,"timeout_ms":null}}"#;
        let request: Request = serde_json::from_str(old).unwrap();
        assert_eq!(
            request.call,
            Call::Browser {
                command: BrowserCommand::Screenshot {
                    full_page: true,
                    filename: None,
                    target: None,
                },
                intent: None,
                timeout_ms: None,
            }
        );
    }

    #[test]
    fn step_2_codes_are_snake_case() {
        let codes = [
            (ErrorCode::StaleRef, "stale_ref"),
            (ErrorCode::NoMatch, "no_match"),
            (ErrorCode::StrictMode, "strict_mode"),
            (ErrorCode::EvalError, "eval_error"),
            (ErrorCode::UnknownRequest, "unknown_request"),
            (ErrorCode::NoBrowser, "no_browser"),
        ];
        for (code, name) in codes {
            assert_eq!(serde_json::to_string(&code).unwrap(), format!("\"{name}\""));
        }
    }

    #[test]
    fn an_error_detail_is_optional() {
        let bare: ApiError =
            serde_json::from_str(r#"{"code":"stale_ref","message":"e5 is gone"}"#).unwrap();
        assert_eq!(bare.detail, None);
        let full = ApiError {
            code: ErrorCode::StrictMode,
            message: "getByRole('button') matches 2 elements".into(),
            detail: Some("1) <button>Réserver</button>".into()),
        };
        let json = serde_json::to_string(&full).unwrap();
        assert_eq!(
            json,
            r#"{"code":"strict_mode","message":"getByRole('button') matches 2 elements","detail":"1) <button>Réserver</button>"}"#
        );
        assert_eq!(serde_json::from_str::<ApiError>(&json).unwrap(), full);
    }

    #[test]
    fn a_browser_result_carries_text_and_counts() {
        let result = BrowserResult {
            url: "http://localhost:3000/".into(),
            title: "Brumelonde".into(),
            file: None,
            restarted: false,
            dismissed_dialogs: Vec::new(),
            more_dialogs: 0,
            text: Some("- heading \"Brumelonde\" [ref=e1]".into()),
            new: BugCounts {
                failed_requests: 1,
                ..BugCounts::default()
            },
        };
        let json = serde_json::to_value(&result).unwrap();
        assert_eq!(json["text"], "- heading \"Brumelonde\" [ref=e1]");
        assert_eq!(
            json["new"],
            serde_json::json!({"console_errors": 0, "console_warnings": 0, "exceptions": 0,
                "failed_requests": 1, "dialogs": 0})
        );
        assert_eq!(
            serde_json::from_value::<BrowserResult>(json).unwrap(),
            result
        );
    }

    /// `goto` and `open` retry a refused connection for 30 s before their own timeout; `close`
    /// waits on Chromium whatever the timeout.
    #[test]
    fn browser_budget() {
        let goto = BrowserCommand::Goto { url: "x".into() };
        assert_eq!(goto.budget(None), Duration::from_secs(40));
        assert_eq!(goto.budget(Some(2000)), Duration::from_secs(32));
        assert_eq!(
            BrowserCommand::Open { url: None }.budget(None),
            Duration::from_secs(40)
        );
        assert_eq!(BrowserCommand::Reload.budget(None), Duration::from_secs(10));
        assert_eq!(
            BrowserCommand::Reload.budget(Some(1500)),
            Duration::from_millis(1500)
        );
        assert_eq!(
            BrowserCommand::Close.budget(Some(1)),
            Duration::from_secs(10)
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
