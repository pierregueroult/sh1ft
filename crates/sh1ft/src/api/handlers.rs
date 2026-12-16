//! The app's answers to the local API, past the server's checks.
//!
//! A call naming a folder (`diff.show`, `diff.get`, `mr.open`) acts on the task of that folder
//! only when it belongs to the repository bound to the caller's token ([`AppHandler::task_for`]):
//! the repository of the terminal's spawn folder, else of the first request that names one.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use futures::FutureExt;
use futures::channel::oneshot;
use futures::future::BoxFuture;
use sh1ft_api::{
    ApiError, Call, DiffGetResult, DiffShowResult, ErrorCode, FileStat, HelloResult, MrOpenResult,
    PROTOCOL_VERSION, Response,
};
use sh1ft_git::{GitError, Limits, Task};

use super::server::{Caller, Handler, ServerHandle};
use super::tokens::Tokens;

/// Requests queued for the window before their senders wait.
pub const UI_QUEUE: usize = 32;
/// The longest the window may take to say whether a terminal runs, or where it started.
const LIVE_DEADLINE: Duration = Duration::from_secs(5);
/// The longest a call that runs git may take before its caller is answered.
const GIT_DEADLINE: Duration = Duration::from_secs(30);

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
    /// The folder `terminal` was started in, as the core reports it (`None` when it cannot).
    SpawnFolder {
        terminal: String,
        reply: oneshot::Sender<Option<PathBuf>>,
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

/// The handler behind the socket; reaches the window through `ui`, and the tokens' repository
/// bindings through `tokens`.
#[derive(Clone)]
pub struct AppHandler {
    ui: smol::channel::Sender<UiRequest>,
    tokens: Arc<Mutex<Tokens>>,
}

impl AppHandler {
    pub fn new(ui: smol::channel::Sender<UiRequest>, tokens: Arc<Mutex<Tokens>>) -> AppHandler {
        AppHandler { ui, tokens }
    }

    /// The task of `cwd`, for `caller`. A terminal's request must name a folder of the
    /// repository bound to its token (`OutsideTask`); the first such request binds it. The
    /// owner's gestures name any folder.
    pub async fn task_for(&self, caller: &Caller, cwd: PathBuf) -> Result<Task, ApiError> {
        if !cwd.is_absolute() {
            return Err(api_error(
                ErrorCode::BadRequest,
                format!("{} is not an absolute path", cwd.display()),
            ));
        }
        let shown = cwd.clone();
        let (task, repo) = smol::unblock(move || resolve_repo(&cwd))
            .await
            .map_err(git_error)?;
        let Caller::Terminal(terminal) = caller else {
            return Ok(task);
        };
        let bound = match self.bound_repo(terminal)? {
            Some(bound) => bound,
            None => {
                // The spawn folder's repository, else this request's. Looked up before taking
                // the lock, so the check below binds only if no other request did meanwhile.
                let spawned = match self.spawn_folder(terminal).await {
                    Some(folder) => smol::unblock(move || resolve_repo(&folder).ok())
                        .await
                        .map(|(_, repo)| repo),
                    None => None,
                };
                self.bind_once(terminal, spawned.unwrap_or_else(|| repo.clone()))?
            }
        };
        if bound != repo {
            return Err(api_error(
                ErrorCode::OutsideTask,
                format!(
                    "{} is outside this pane's repository ({})",
                    shown.display(),
                    bound.display()
                ),
            ));
        }
        Ok(task)
    }

    /// The repository bound to `terminal`'s token, if any.
    fn bound_repo(&self, terminal: &str) -> Result<Option<PathBuf>, ApiError> {
        let tokens = self.tokens.lock().unwrap_or_else(PoisonError::into_inner);
        let token = tokens.token_of_terminal(terminal).ok_or_else(token_gone)?;
        Ok(tokens.repo_of(token).map(Path::to_path_buf))
    }

    /// Binds `repo` to `terminal`'s token unless one is bound already; the bound one.
    fn bind_once(&self, terminal: &str, repo: PathBuf) -> Result<PathBuf, ApiError> {
        let mut tokens = self.tokens.lock().unwrap_or_else(PoisonError::into_inner);
        let token = tokens
            .token_of_terminal(terminal)
            .ok_or_else(token_gone)?
            .to_owned();
        if let Some(bound) = tokens.repo_of(&token) {
            return Ok(bound.to_path_buf());
        }
        // Best effort: the binding holds in memory, which is what this run checks; an unsaved
        // file only lets a crash's next run bind again.
        let _ = tokens.bind_repo(&token, &repo);
        Ok(repo)
    }

    /// Where the window says `terminal` started; no answer in time, or no window, is `None`.
    async fn spawn_folder(&self, terminal: &str) -> Option<PathBuf> {
        let (reply, answer) = oneshot::channel();
        let request = UiRequest::SpawnFolder {
            terminal: terminal.to_owned(),
            reply,
        };
        let asked = async {
            self.ui.send(request).await.ok()?;
            answer.await.ok().flatten()
        };
        smol::future::or(asked, async {
            smol::Timer::after(LIVE_DEADLINE).await;
            None
        })
        .await
    }

    async fn diff_get(self, caller: Caller, cwd: PathBuf) -> Response {
        let task = match self.task_for(&caller, cwd).await {
            Ok(task) => task,
            Err(error) => return refusal(error),
        };
        let read = smol::unblock(move || {
            let diff = sh1ft_git::diff(&task, &Limits::DEFAULT)?;
            let unified = sh1ft_git::unified(&task)?;
            Ok::<_, GitError>((diff, unified))
        });
        match read.await {
            Ok((diff, unified)) => Response::success(DiffGetResult {
                unified,
                files: diff
                    .files
                    .into_iter()
                    .map(|file| FileStat {
                        path: file.path,
                        added: file.added,
                        removed: file.removed,
                    })
                    .collect(),
            }),
            Err(error) => refusal(git_error(error)),
        }
    }

    /// Opens (or focuses) the diff pane beside the caller's pane, for the task of `cwd`.
    async fn diff_show(self, caller: Caller, cwd: PathBuf) -> Response {
        let Caller::Terminal(terminal) = caller.clone() else {
            return Response::failure(ErrorCode::BadRequest, "diff.show names a pane's terminal");
        };
        let task = match self.task_for(&caller, cwd).await {
            Ok(task) => task,
            Err(error) => return refusal(error),
        };
        let (reply, answer) = oneshot::channel();
        let request = UiRequest::DiffShow {
            terminal,
            cwd: task.root,
            reply,
        };
        if self.ui.send(request).await.is_err() {
            return refusal(no_window());
        }
        match answer.await {
            Ok(Ok(result)) => Response::success(result),
            Ok(Err(error)) => refusal(error),
            Err(_) => refusal(no_window()),
        }
    }

    /// The folder check, then what the later tasks fill in.
    async fn checked_only(self, caller: Caller, cwd: PathBuf) -> Response {
        match self.task_for(&caller, cwd).await {
            Ok(_) => refusal(not_available()),
            Err(error) => refusal(error),
        }
    }
}

impl Handler for AppHandler {
    fn handle(&self, caller: Caller, call: Call) -> BoxFuture<'static, Response> {
        let this = self.clone();
        match (caller, call) {
            (Caller::Terminal(terminal), Call::Hello) => {
                futures::future::ready(Response::success(HelloResult {
                    version: PROTOCOL_VERSION,
                    terminal,
                }))
                .boxed()
            }
            (Caller::Owner, Call::Hello) => futures::future::ready(Response::failure(
                ErrorCode::BadRequest,
                "hello names a pane's terminal",
            ))
            .boxed(),
            (caller, Call::DiffGet { cwd }) => {
                within_git_deadline(GIT_DEADLINE, this.diff_get(caller, cwd)).boxed()
            }
            (caller, Call::DiffShow { cwd }) => {
                within_git_deadline(GIT_DEADLINE, this.diff_show(caller, cwd)).boxed()
            }
            // Task 9 opens the merge request; the folder is checked already.
            (caller, Call::MrOpen { cwd, .. }) => {
                within_git_deadline(GIT_DEADLINE, this.checked_only(caller, cwd)).boxed()
            }
        }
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

/// `work`'s answer, or `Internal` once `deadline` passed. The caller is answered then, but a git
/// process already started on the blocking pool runs to its end: it cannot be cancelled from
/// here, and it only reads.
async fn within_git_deadline(deadline: Duration, work: impl Future<Output = Response>) -> Response {
    smol::future::or(work, async {
        smol::Timer::after(deadline).await;
        Response::failure(
            ErrorCode::Internal,
            format!("git did not answer in {} seconds", deadline.as_secs()),
        )
    })
    .await
}

/// The task of `cwd` and its repository's canonical `git-common-dir`.
fn resolve_repo(cwd: &Path) -> Result<(Task, PathBuf), GitError> {
    let task = sh1ft_git::resolve(cwd)?;
    let repo = task
        .common_dir
        .canonicalize()
        .map_err(|e| GitError::Failed(format!("cannot read the repository folder: {e}")))?;
    Ok((task, repo))
}

fn git_error(error: GitError) -> ApiError {
    let code = match error {
        GitError::NotInRepo => ErrorCode::NotInRepo,
        GitError::DetachedHead => ErrorCode::DetachedHead,
        GitError::NoDefaultBranch => ErrorCode::NoDefaultBranch,
        GitError::DefaultBranch => ErrorCode::DefaultBranch,
        GitError::NoOrigin => ErrorCode::NoOrigin,
        GitError::Failed(_) => ErrorCode::Git,
    };
    api_error(code, error.to_string())
}

/// The token went between the server's check and the handler (its pane closed).
fn token_gone() -> ApiError {
    api_error(
        ErrorCode::Unauthorized,
        "the token's terminal no longer runs",
    )
}

fn api_error(code: ErrorCode, message: impl Into<String>) -> ApiError {
    ApiError {
        code,
        message: message.into(),
    }
}

fn refusal(error: ApiError) -> Response {
    Response::failure(error.code, error.message)
}

/// The window went before answering.
fn no_window() -> ApiError {
    api_error(ErrorCode::Internal, "the window did not answer")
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
        let dir = std::env::temp_dir().join("sh1ft-handler-tests-unused");
        let tokens = Arc::new(Mutex::new(Tokens::load(dir.join("tokens.json"))));
        (AppHandler::new(ui, tokens), requests)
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
    fn owner_needs_an_absolute_folder() {
        let (handler, _requests) = handler();
        let response = block_on(handler.handle(
            Caller::Owner,
            Call::DiffShow {
                cwd: "relative".into(),
            },
        ));
        assert_eq!(response.error.unwrap().code, ErrorCode::BadRequest);
    }

    #[test]
    fn git_deadline_answers_internal() {
        let start = std::time::Instant::now();
        let response = block_on(within_git_deadline(
            Duration::from_millis(50),
            futures::future::pending(),
        ));
        assert!(start.elapsed() < Duration::from_secs(5));
        let error = response.error.unwrap();
        assert_eq!(error.code, ErrorCode::Internal);
        assert!(
            error.message.starts_with("git did not answer in"),
            "{}",
            error.message
        );
        let message = block_on(within_git_deadline(GIT_DEADLINE, async {
            Response::failure(ErrorCode::Git, "fast")
        }))
        .error
        .unwrap()
        .message;
        assert_eq!(message, "fast");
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
