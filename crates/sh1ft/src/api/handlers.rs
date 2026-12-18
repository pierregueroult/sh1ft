//! The app's answers to the local API, past the server's checks.
//!
//! A call naming a folder (`diff.show`, `diff.get`, `mr.open`) acts on the task of that folder
//! only when it belongs to the repository bound to the caller's token ([`AppHandler::task_for`]):
//! the repository of the terminal's spawn folder, else of the first request that names one.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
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

use super::mr::{self, ForgeAccess, MrRefused, MrRequest, git_error};
use super::server::{Caller, Handler, InFlight, ServerHandle};
use super::tokens::Tokens;

/// Requests queued for the window before their senders wait.
pub const UI_QUEUE: usize = 32;
/// The longest the window may take to say whether a terminal runs, or where it started.
const LIVE_DEADLINE: Duration = Duration::from_secs(5);
/// The longest a call that runs git may take before its caller is answered.
const GIT_DEADLINE: Duration = Duration::from_secs(30);
/// The longest `mr.open` may take: its push runs the owner's pre-push hooks.
pub const MR_DEADLINE: Duration = Duration::from_secs(120);
/// The longest a `child.*` call may take, but a wait.
const CHILD_DEADLINE: Duration = Duration::from_secs(10);
/// The core's wait on a child checks in after this many seconds, the child still working.
pub const CHILD_WAIT_SECONDS: u32 = 170;
/// The longest a `child.*` call that waits may take: the core's check-in, then the run and the
/// read around it.
const CHILD_WAIT_DEADLINE: Duration = Duration::from_secs(CHILD_WAIT_SECONDS as u64 + 10);

/// The running server, for the quit to wait on its work.
pub struct ApiServer(pub Arc<ServerHandle>);

impl gpui::Global for ApiServer {}

/// The handler, for the owner's own gestures in the UI (`m` in a diff pane): they take the
/// same path as the socket's requests, as [`Caller::Owner`].
pub struct ApiHandler(pub AppHandler);

impl gpui::Global for ApiHandler {}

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
    /// A `child.*` call from the terminal `caller`, checked and run by the window: it holds
    /// the panes, which tell a descendant of `caller` from a stranger, and the core client.
    Child {
        caller: String,
        call: Call,
        reply: oneshot::Sender<Result<serde_json::Value, ApiError>>,
    },
}

/// The handler behind the socket; reaches the window through `ui`, and the tokens' repository
/// bindings through `tokens`.
#[derive(Clone)]
pub struct AppHandler {
    ui: smol::channel::Sender<UiRequest>,
    tokens: Arc<Mutex<Tokens>>,
    forge: ForgeAccess,
    /// Merge requests at work on a blocking thread, which outlive their caller's deadline.
    blocking: Arc<AtomicUsize>,
    /// The work trees with a merge request at work, until its blocking job really ends.
    opening: Arc<Mutex<HashSet<PathBuf>>>,
}

impl AppHandler {
    pub fn new(
        ui: smol::channel::Sender<UiRequest>,
        tokens: Arc<Mutex<Tokens>>,
        forge: ForgeAccess,
    ) -> AppHandler {
        AppHandler {
            ui,
            tokens,
            forge,
            blocking: Arc::new(AtomicUsize::new(0)),
            opening: Arc::default(),
        }
    }

    /// The count of merge requests at work, for the quit to wait on even without a server.
    pub fn mr_jobs(&self) -> Arc<AtomicUsize> {
        self.blocking.clone()
    }

    /// Opens the merge request of the task of `cwd`, for `caller`: the folder check, one at a
    /// time per work tree (`Busy`), then [`mr::open`] on a blocking thread, counted until it
    /// ends. Past [`MR_DEADLINE`] the caller is answered `Internal`; the push, already started,
    /// runs to its end.
    pub async fn open_mr(
        &self,
        caller: &Caller,
        cwd: PathBuf,
        request: MrRequest,
    ) -> Result<MrOpenResult, MrRefused> {
        let work = async {
            let task = self.task_for(caller, cwd).await?;
            let opening = Opening::start(&self.opening, &task.root)?;
            let forge = self.forge.clone();
            let busy = InFlight::start(&self.blocking);
            smol::unblock(move || {
                let _busy = busy;
                let _opening = opening;
                mr::open(&task, &forge, &request)
            })
            .await
        };
        smol::future::or(work, async {
            smol::Timer::after(MR_DEADLINE).await;
            Err(MrRefused::from(api_error(
                ErrorCode::Internal,
                format!(
                    "the merge request did not finish in {} seconds",
                    MR_DEADLINE.as_secs()
                ),
            )))
        })
        .await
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
                    // `common_dir`, not `resolve`: a shell started on a detached HEAD
                    // still binds its repository.
                    Some(folder) => {
                        smol::unblock(move || sh1ft_git::common_dir(&folder).ok()).await
                    }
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

    /// Hands a `child.*` call to the window, past the checks that need no window: a pane's
    /// terminal only, and a run names a program and an absolute folder.
    async fn child(self, caller: Caller, call: Call) -> Response {
        let Caller::Terminal(caller) = caller else {
            return Response::failure(ErrorCode::BadRequest, "child calls name a pane's terminal");
        };
        if let Call::Run { cwd, argv, .. } = &call {
            if argv.is_empty() {
                return Response::failure(ErrorCode::BadRequest, "child.run needs a program");
            }
            if !cwd.is_absolute() {
                return Response::failure(
                    ErrorCode::BadRequest,
                    format!("{} is not an absolute path", cwd.display()),
                );
            }
        }
        let waits = matches!(call, Call::Wait { .. } | Call::Run { wait: true, .. });
        let deadline = if waits {
            CHILD_WAIT_DEADLINE
        } else {
            CHILD_DEADLINE
        };
        let (reply, answer) = oneshot::channel();
        let asked = async {
            if self
                .ui
                .send(UiRequest::Child {
                    caller,
                    call,
                    reply,
                })
                .await
                .is_err()
            {
                return refusal(no_window());
            }
            match answer.await {
                Ok(Ok(result)) => Response::success(result),
                Ok(Err(error)) => refusal(error),
                Err(_) => refusal(no_window()),
            }
        };
        smol::future::or(asked, async {
            smol::Timer::after(deadline).await;
            Response::failure(
                ErrorCode::Internal,
                format!("the core did not answer in {} seconds", deadline.as_secs()),
            )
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
            (
                caller,
                Call::MrOpen {
                    cwd,
                    title,
                    description,
                    draft,
                },
            ) => async move {
                let request = MrRequest {
                    title,
                    description,
                    draft,
                };
                match this.open_mr(&caller, cwd, request).await {
                    Ok(result) => Response::success(result),
                    Err(refused) => refusal(refused.error),
                }
            }
            .boxed(),
            (
                caller,
                call @ (Call::Run { .. }
                | Call::Ls
                | Call::Read { .. }
                | Call::Wait { .. }
                | Call::Send { .. }
                | Call::Interrupt { .. }
                | Call::Stop { .. }),
            ) => this.child(caller, call).boxed(),
        }
    }

    fn busy(&self) -> usize {
        self.blocking.load(Ordering::SeqCst)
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

/// A work tree's merge request at work, from its check to the end of its blocking job (past
/// the caller's deadline too): a second one for the same work tree is refused meanwhile.
struct Opening {
    all: Arc<Mutex<HashSet<PathBuf>>>,
    root: PathBuf,
}

impl Opening {
    fn start(all: &Arc<Mutex<HashSet<PathBuf>>>, root: &Path) -> Result<Opening, MrRefused> {
        let mut set = all.lock().unwrap_or_else(PoisonError::into_inner);
        if !set.insert(root.to_path_buf()) {
            return Err(api_error(
                ErrorCode::Busy,
                "a merge request is already being opened for this task: wait for it to finish",
            )
            .into());
        }
        Ok(Opening {
            all: all.clone(),
            root: root.to_path_buf(),
        })
    }
}

impl Drop for Opening {
    fn drop(&mut self) {
        self.all
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.root);
    }
}

fn refusal(error: ApiError) -> Response {
    Response::failure(error.code, error.message)
}

/// The window went before answering.
fn no_window() -> ApiError {
    api_error(ErrorCode::Internal, "the window did not answer")
}

#[cfg(test)]
mod tests {
    use futures::executor::block_on;

    use super::*;

    fn handler() -> (AppHandler, smol::channel::Receiver<UiRequest>) {
        let (ui, requests) = smol::channel::bounded(UI_QUEUE);
        let dir = std::env::temp_dir().join("sh1ft-handler-tests-unused");
        let tokens = Arc::new(Mutex::new(Tokens::load(dir.join("tokens.json"))));
        let forge = ForgeAccess {
            store: Arc::new(sh1ft_forge::MemoryStore::new()),
            connect: Arc::new(|_, _| Err(sh1ft_forge::ForgeError::Network)),
        };
        (AppHandler::new(ui, tokens, forge), requests)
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

    /// One call of each `child.*` method.
    fn child_calls() -> Vec<Call> {
        vec![
            Call::Run {
                cwd: "/r".into(),
                argv: vec!["sleep".into(), "9".into()],
                name: None,
                pane: false,
                rm: false,
                outlive: false,
                wait: false,
            },
            Call::Ls,
            Call::Read {
                child: "t4".into(),
                lines: 10,
            },
            Call::Wait { child: "t4".into() },
            Call::Send {
                child: "t4".into(),
                text: "go".into(),
            },
            Call::Interrupt { child: "t4".into() },
            Call::Stop { child: "t4".into() },
        ]
    }

    #[test]
    fn child_calls_from_the_owner_are_refused() {
        let (handler, requests) = handler();
        for call in child_calls() {
            let response = block_on(handler.handle(Caller::Owner, call.clone()));
            assert_eq!(
                response.error.unwrap().code,
                ErrorCode::BadRequest,
                "{call:?}"
            );
        }
        assert!(requests.try_recv().is_err(), "nothing reaches the window");
    }

    #[test]
    fn a_child_call_goes_to_the_window() {
        let (handler, requests) = handler();
        let calls = child_calls();
        let count = calls.len();
        let window = std::thread::spawn(move || {
            let mut seen = Vec::new();
            for _ in 0..count {
                match requests.recv_blocking() {
                    Ok(UiRequest::Child {
                        caller,
                        call,
                        reply,
                    }) => {
                        seen.push((caller, call));
                        let _ = reply.send(Ok(serde_json::json!({"text": "hi"})));
                    }
                    _ => panic!("a child call"),
                }
            }
            seen
        });
        for call in calls.clone() {
            let response = block_on(handler.handle(Caller::Terminal("t1".into()), call));
            assert_eq!(response.result.unwrap()["text"], "hi");
        }
        let seen = window.join().unwrap();
        let expected: Vec<(String, Call)> = calls.into_iter().map(|c| ("t1".into(), c)).collect();
        assert_eq!(seen, expected);
    }

    #[test]
    fn a_child_call_relays_the_window_refusal() {
        let (handler, requests) = handler();
        let window = std::thread::spawn(move || match requests.recv_blocking() {
            Ok(UiRequest::Child { reply, .. }) => {
                let _ = reply.send(Err(api_error(ErrorCode::NotAChild, "t9 is not your child")));
            }
            _ => panic!("a child call"),
        });
        let response = block_on(handler.handle(
            Caller::Terminal("t1".into()),
            Call::Stop { child: "t9".into() },
        ));
        assert_eq!(response.error.unwrap().code, ErrorCode::NotAChild);
        window.join().unwrap();
    }

    #[test]
    fn a_run_needs_a_program_and_an_absolute_folder() {
        let (handler, requests) = handler();
        let run = |cwd: &str, argv: Vec<String>| Call::Run {
            cwd: cwd.into(),
            argv,
            name: None,
            pane: false,
            rm: false,
            outlive: false,
            wait: false,
        };
        for call in [run("/r", Vec::new()), run("relative", vec!["ls".into()])] {
            let response = block_on(handler.handle(Caller::Terminal("t1".into()), call));
            assert_eq!(response.error.unwrap().code, ErrorCode::BadRequest);
        }
        assert!(requests.try_recv().is_err(), "nothing reaches the window");
    }

    #[test]
    fn a_child_call_without_a_window_is_internal() {
        let (handler, requests) = handler();
        drop(requests);
        let response = block_on(handler.handle(Caller::Terminal("t1".into()), Call::Ls));
        assert_eq!(response.error.unwrap().code, ErrorCode::Internal);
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
