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
    }
}
