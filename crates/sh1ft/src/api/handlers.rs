//! The app's answers to the local API, past the server's checks.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use futures::FutureExt;
use futures::channel::oneshot;
use futures::future::BoxFuture;
use sh1ft_api::{
    ApiError, Call, DiffShowResult, ErrorCode, HelloResult, MrOpenResult, PROTOCOL_VERSION,
    Response,
};

use super::server::{Caller, Handler, ServerHandle};

/// Requests queued for the window before their senders wait.
pub const UI_QUEUE: usize = 32;
/// The longest the window may take to say whether a terminal runs.
const LIVE_DEADLINE: Duration = Duration::from_secs(5);

/// The running server, for the quit to wait on its work.
pub struct ApiServer(pub Arc<ServerHandle>);

impl gpui::Global for ApiServer {}

/// What only the window can do, asked from the API's tasks; the window answers on `reply`.
pub enum UiRequest {
    /// Whether the core still lists `terminal` among its live terminals.
    Live {
        terminal: String,
        reply: oneshot::Sender<bool>,
    },
    /// Opens the diff view next to `terminal`'s pane, for the repository of `cwd`.
    DiffShow {
        terminal: String,
        cwd: PathBuf,
        reply: oneshot::Sender<Result<DiffShowResult, ApiError>>,
    },
    /// Opens or finds the merge request of `terminal`'s branch in `cwd`.
    MrOpen {
        terminal: String,
        cwd: PathBuf,
        title: Option<String>,
        description: Option<String>,
        draft: bool,
        reply: oneshot::Sender<Result<MrOpenResult, ApiError>>,
    },
}

/// The handler behind the socket; reaches the window through `ui`.
pub struct AppHandler {
    ui: smol::channel::Sender<UiRequest>,
}

impl AppHandler {
    pub fn new(ui: smol::channel::Sender<UiRequest>) -> AppHandler {
        AppHandler { ui }
    }
}

impl Handler for AppHandler {
    fn handle(&self, caller: Caller, call: Call) -> BoxFuture<'static, Response> {
        let response = match (caller, call) {
            (Caller::Terminal(terminal), Call::Hello) => Response::success(HelloResult {
                version: PROTOCOL_VERSION,
                terminal,
            }),
            (Caller::Owner, Call::Hello) => {
                Response::failure(ErrorCode::BadRequest, "hello names a pane's terminal")
            }
            (_, Call::DiffShow { .. } | Call::DiffGet { .. } | Call::MrOpen { .. }) => {
                Response::failure(ErrorCode::Internal, "not available yet")
            }
        };
        futures::future::ready(response).boxed()
    }

    /// Asks the window, which holds the current core connection; no answer in time, or no
    /// window, is "no".
    fn is_live(&self, terminal: &str) -> BoxFuture<'static, bool> {
        let ui = self.ui.clone();
        let terminal = terminal.to_owned();
        async move {
            let (reply, answer) = oneshot::channel();
            let asked = async {
                ui.send(UiRequest::Live { terminal, reply }).await.ok()?;
                answer.await.ok()
            };
            smol::future::or(asked, async {
                smol::Timer::after(LIVE_DEADLINE).await;
                None
            })
            .await
            .unwrap_or(false)
        }
        .boxed()
    }
}

/// What the window answers a request it cannot serve yet.
pub fn not_available() -> ApiError {
    ApiError {
        code: ErrorCode::Internal,
        message: "not available yet".into(),
    }
}

#[cfg(test)]
mod tests {
    use futures::executor::block_on;

    use super::*;

    fn handler() -> (AppHandler, smol::channel::Receiver<UiRequest>) {
        let (ui, requests) = smol::channel::bounded(UI_QUEUE);
        (AppHandler::new(ui), requests)
    }

    #[test]
    fn hello_names_the_caller() {
        let (handler, _requests) = handler();
        let response = block_on(handler.handle(Caller::Terminal("t1".into()), Call::Hello));
        let hello: HelloResult = serde_json::from_value(response.result.unwrap()).unwrap();
        assert_eq!(hello.terminal, "t1");
        assert_eq!(hello.version, PROTOCOL_VERSION);
    }

    #[test]
    fn later_calls_are_not_available_yet() {
        let (handler, _requests) = handler();
        let calls = [
            Call::DiffShow { cwd: "/r".into() },
            Call::DiffGet { cwd: "/r".into() },
            Call::MrOpen {
                cwd: "/r".into(),
                title: None,
                description: None,
                draft: false,
            },
        ];
        for call in calls {
            let response = block_on(handler.handle(Caller::Terminal("t1".into()), call));
            assert_eq!(response.error.unwrap().code, ErrorCode::Internal);
        }
    }

    #[test]
    fn live_asks_the_window() {
        let (handler, requests) = handler();
        let window = std::thread::spawn(move || {
            for _ in 0..2 {
                match requests.recv_blocking() {
                    Ok(UiRequest::Live { terminal, reply }) => {
                        let _ = reply.send(terminal == "t1");
                    }
                    _ => panic!("a liveness question"),
                }
            }
        });
        assert!(block_on(handler.is_live("t1")));
        assert!(!block_on(handler.is_live("t2")));
        window.join().unwrap();
    }

    #[test]
    fn no_window_is_not_live() {
        let (handler, requests) = handler();
        drop(requests);
        assert!(!block_on(handler.is_live("t1")));
    }

    #[test]
    fn unanswered_is_not_live() {
        let (handler, requests) = handler();
        // The window takes the question and drops it without answering.
        let window = std::thread::spawn(move || drop(requests.recv_blocking()));
        assert!(!block_on(handler.is_live("t1")));
        window.join().unwrap();
    }
}
