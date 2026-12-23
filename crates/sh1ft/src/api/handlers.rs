//! The app's answers to the local API, past the server's checks.
//!
//! A call naming a folder (`diff.show`, `diff.get`, `mr.open`) acts on the task of that folder
//! only when it belongs to the repository bound to the caller's token ([`AppHandler::task_for`]):
//! the repository of the terminal's spawn folder, else of the first request that names one. A
//! pane and the children it starts share one binding, in a family record keyed by the root's
//! token, which outlives the root while a member lives.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use futures::FutureExt;
use futures::channel::oneshot;
use futures::future::BoxFuture;
use sh1ft_api::{
    ApiError, BROWSER_START, BROWSER_TIMEOUT_MAX_MS, BrowserCommand, BrowserResult, CONSOLE_LEVELS,
    Call, DiffGetResult, DiffShowResult, ErrorCode, FileStat, HelloResult, MrOpenResult,
    PROTOCOL_VERSION, Response, text,
};
use sh1ft_git::{GitError, Limits, Task};

use super::mr::{self, ForgeAccess, MrRefused, MrRequest, git_error};
use super::server::{Caller, Handler, InFlight, Pane, ServerHandle};
use super::tokens::Tokens;
use crate::browser::ellipsized;

/// Requests queued for the window before their senders wait.
pub const UI_QUEUE: usize = 32;
/// The longest the window may take to say whether a terminal runs, or where it started.
const LIVE_DEADLINE: Duration = Duration::from_secs(5);
/// The longest a call that runs git may take before its caller is answered.
const GIT_DEADLINE: Duration = Duration::from_secs(30);
/// The longest `mr.open` may take: its push runs the owner's pre-push hooks.
pub const MR_DEADLINE: Duration = Duration::from_secs(120);
/// The longest the window and the core may take on a `child.*` call, but a wait; a run's
/// lookup of its caller's repository comes before, within [`LIVE_DEADLINE`].
const CHILD_DEADLINE: Duration = Duration::from_secs(10);
/// The core's wait on a child checks in after this many seconds, the child still working.
pub const CHILD_WAIT_SECONDS: u32 = 170;
/// The longest a `child.*` call that waits may take: the core's check-in, then the run and the
/// read around it.
const CHILD_WAIT_DEADLINE: Duration = Duration::from_secs(CHILD_WAIT_SECONDS as u64 + 10);
/// How much longer than a browser command's budget the window may take: the app answers
/// before the `sh1ft` command gives up on it.
const BROWSER_MARGIN: Duration = Duration::from_secs(3);
/// The longest an intent is kept, in characters.
const INTENT_CHARS: usize = 200;
/// The longest page URL or title an answer carries, in characters, `…` included.
const PAGE_TEXT_MAX: usize = 2048;
/// The largest viewport side `resize` accepts, in CSS pixels.
const VIEWPORT_MAX: u32 = 10_000;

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
        /// For a run: the caller's token, whose family the child's token joins (`None` for any
        /// other call).
        family: Option<String>,
        reply: oneshot::Sender<Result<serde_json::Value, ApiError>>,
    },
    /// A `browser` call from the terminal `caller`, run by the window on the browser of the
    /// caller's task, which it resolves from the terminal alone.
    Browser {
        caller: String,
        call: Call,
        reply: oneshot::Sender<Result<serde_json::Value, ApiError>>,
    },
}

/// A folder's repository, for the one a token acts on.
enum Spawned {
    /// The window could not say where the terminal started, or git could not read the folder.
    Unknown,
    /// A folder in no repository (a shell opened in `$HOME`).
    NoRepo,
    /// The canonical `git-common-dir` of the folder's repository.
    Repo(PathBuf),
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
        let Caller::Terminal(pane) = caller else {
            return Ok(task);
        };
        let bound = match self.bound_repo(pane)? {
            Some(bound) => bound,
            None => {
                // The spawn folder's repository, else, for a folder in no repository, this
                // request's; a folder that cannot be told binds nothing. Looked up before taking
                // the lock, so the check below binds only if no other request did meanwhile.
                let spawned = match self.spawn_repo(&pane.terminal).await {
                    Spawned::Repo(spawned) => spawned,
                    Spawned::NoRepo => repo.clone(),
                    Spawned::Unknown => return Err(unresolved_repo()),
                };
                self.bind_once(pane, spawned)?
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

    /// The family a child of `pane`, started in `cwd`, joins: the caller's token. A family
    /// not bound yet is bound first to the first of the caller's spawn folder's and `cwd`'s
    /// repositories, as the caller's own first request would; neither in one leaves it unbound,
    /// and the child's or any member's first request binds it for all. A lookup that cannot
    /// tell, or takes over [`LIVE_DEADLINE`] in all, refuses: the family would otherwise bind
    /// the repository of a folder of its caller's choosing.
    async fn caller_family(&self, pane: &Pane, cwd: &Path) -> Result<String, ApiError> {
        if self.bound_repo(pane)?.is_none() {
            self.bind_from_folders(pane, cwd).await?;
        }
        self.family_token(pane)
    }

    /// Binds `pane`'s family to the repository of its spawn folder, else of `cwd`.
    async fn bind_from_folders(&self, pane: &Pane, cwd: &Path) -> Result<(), ApiError> {
        let lookup = async {
            match self.spawn_repo(&pane.terminal).await {
                Spawned::NoRepo => repo_of_folder(cwd.to_path_buf()).await,
                spawned => spawned,
            }
        };
        let found = smol::future::or(lookup, async {
            smol::Timer::after(LIVE_DEADLINE).await;
            Spawned::Unknown
        })
        .await;
        match found {
            // A concurrent request may have bound another one first: its is the family's.
            Spawned::Repo(repo) => self.bind_once(pane, repo).map(drop),
            Spawned::NoRepo => Ok(()),
            Spawned::Unknown => Err(unresolved_repo()),
        }
    }

    /// The repository of the folder `terminal` started in, as far as the window and git say.
    async fn spawn_repo(&self, terminal: &str) -> Spawned {
        match self.spawn_folder(terminal).await {
            Some(folder) => repo_of_folder(folder).await,
            None => Spawned::Unknown,
        }
    }

    /// `pane`'s token, whose family a child joins. A member whose family's record is missing
    /// is refused: it never binds a repository of its own.
    fn family_token(&self, pane: &Pane) -> Result<String, ApiError> {
        let tokens = self.tokens.lock().unwrap_or_else(PoisonError::into_inner);
        family_token_of(&tokens, pane)
    }

    /// The repository bound to `pane`'s family, if any.
    fn bound_repo(&self, pane: &Pane) -> Result<Option<PathBuf>, ApiError> {
        let tokens = self.tokens.lock().unwrap_or_else(PoisonError::into_inner);
        let token = family_token_of(&tokens, pane)?;
        Ok(tokens.repo_of(&token).map(Path::to_path_buf))
    }

    /// Binds `repo` to `pane`'s family unless one is bound already; the bound one. The first
    /// repository any member binds is the whole family's.
    fn bind_once(&self, pane: &Pane, repo: PathBuf) -> Result<PathBuf, ApiError> {
        let mut tokens = self.tokens.lock().unwrap_or_else(PoisonError::into_inner);
        let token = family_token_of(&tokens, pane)?;
        if let Some(bound) = tokens.repo_of(&token) {
            return Ok(bound.to_path_buf());
        }
        // Best effort: the binding holds in memory, which is what this run checks; an unsaved
        // file only lets a crash's next run bind again (the family's record was checked above).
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
        let Caller::Terminal(pane) = caller else {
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
        // A run's child joins its caller's family, and acts on that family's one repository,
        // never on one of its own choosing. Looked up before the deadline below, which is the
        // window's and the core's alone.
        let family = match &call {
            Call::Run { cwd, .. } => match self.caller_family(&pane, cwd).await {
                Ok(token) => Some(token),
                Err(error) => return refusal(error),
            },
            _ => None,
        };
        let (reply, answer) = oneshot::channel();
        let asked = async {
            if self
                .ui
                .send(UiRequest::Child {
                    caller: pane.terminal,
                    call,
                    family,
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

    /// Hands a `browser` call to the window: a pane's terminal only, past the checks that need
    /// no window, its intent made printable. The window acts on that terminal's task's browser,
    /// never on one the call names.
    async fn browser(
        self,
        caller: Caller,
        command: BrowserCommand,
        intent: Option<String>,
        timeout_ms: Option<u64>,
    ) -> Response {
        let Caller::Terminal(pane) = caller else {
            return Response::failure(
                ErrorCode::BadRequest,
                "browser calls name a pane's terminal",
            );
        };
        if let Err(error) = check_browser_call(&command, timeout_ms) {
            return refusal(error);
        }
        let deadline = browser_deadline(&command, timeout_ms);
        let closes = command == BrowserCommand::Close;
        let (reply, answer) = oneshot::channel();
        let asked = async {
            let request = UiRequest::Browser {
                caller: pane.terminal,
                call: Call::Browser {
                    command,
                    intent: intent.as_deref().and_then(printable_intent),
                    timeout_ms,
                },
                reply,
            };
            if self.ui.send(request).await.is_err() {
                return refusal(no_window());
            }
            match answer.await {
                Ok(Ok(result)) if closes => Response::success(result),
                Ok(Ok(result)) => match clean_page_answer(result) {
                    Ok(answer) => Response::success(answer),
                    Err(error) => refusal(error),
                },
                Ok(Err(error)) => refusal(clean_page_error(error)),
                Err(_) => refusal(no_window()),
            }
        };
        smol::future::or(asked, async {
            smol::Timer::after(deadline).await;
            Response::failure(
                ErrorCode::Internal,
                format!(
                    "the browser did not answer in {} seconds",
                    deadline.as_secs()
                ),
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
        let Caller::Terminal(Pane { terminal, .. }) = caller.clone() else {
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
            (Caller::Terminal(Pane { terminal, .. }), Call::Hello) => {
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
            (
                caller,
                Call::Browser {
                    command,
                    intent,
                    timeout_ms,
                },
            ) => this.browser(caller, command, intent, timeout_ms).boxed(),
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

/// The repository of `folder`, read off the calling thread. `common_dir`, not `resolve`: a
/// folder on a detached HEAD still has its repository.
async fn repo_of_folder(folder: PathBuf) -> Spawned {
    match smol::unblock(move || sh1ft_git::common_dir(&folder)).await {
        Ok(repo) => Spawned::Repo(repo),
        Err(GitError::NotInRepo) => Spawned::NoRepo,
        Err(_) => Spawned::Unknown,
    }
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

/// The token `pane` presented, from `tokens` already locked: still bound to its terminal, and
/// its family's record found. Never an address lookup: a stale token from an old core may
/// name the same address.
fn family_token_of(tokens: &Tokens, pane: &Pane) -> Result<String, ApiError> {
    if tokens.terminal_of(&pane.token) != Some(pane.terminal.as_str()) {
        return Err(token_gone());
    }
    if tokens.family_root(&pane.token).is_none() {
        return Err(api_error(
            ErrorCode::Unauthorized,
            "this pane's family record is missing: its repository cannot be resolved",
        ));
    }
    Ok(pane.token.clone())
}

/// The longest the window may take on a browser command: the browser's start, which does not
/// count against the command, its budget, and a margin.
fn browser_deadline(command: &BrowserCommand, timeout_ms: Option<u64>) -> Duration {
    BROWSER_START + command.budget(timeout_ms) + BROWSER_MARGIN
}

/// The window's answer to a page command, its page-written text made safe for the agent's
/// terminal ([`text::clean`]): the URL, the title and the dialogs' messages on one line
/// ([`text::one_line`]), the URL and the title cut to [`PAGE_TEXT_MAX`] characters, and the block
/// the command read. Done here too, so `--json` gets it whatever the window did.
fn clean_page_answer(result: serde_json::Value) -> Result<BrowserResult, ApiError> {
    let answer: BrowserResult = serde_json::from_value(result)
        .map_err(|error| api_error(ErrorCode::Internal, error.to_string()))?;
    Ok(BrowserResult {
        url: ellipsized(&text::one_line(&answer.url), PAGE_TEXT_MAX),
        title: ellipsized(&text::one_line(&answer.title), PAGE_TEXT_MAX),
        dismissed_dialogs: answer
            .dismissed_dialogs
            .iter()
            .map(|m| text::one_line(m))
            .collect(),
        text: answer.text.map(|t| text::clean(&t).into_owned()),
        ..answer
    })
}

/// A browser command's failure, which can quote the page (a script's error, a selector's
/// match): its reason on one line, its detail escaped like any page text.
fn clean_page_error(error: ApiError) -> ApiError {
    ApiError {
        message: text::one_line(&error.message),
        detail: error.detail.map(|d| text::clean(&d).into_owned()),
        ..error
    }
}

/// What a browser call must be before the window sees it: a timeout in range, a file named by
/// an absolute path, a viewport with sides from 1 to [`VIEWPORT_MAX`], a URL, a target, a text
/// and a script that are not blank, a known console level, no `--full-page` with a target.
/// `help` is the command's own text, never asked of the app.
fn check_browser_call(command: &BrowserCommand, timeout_ms: Option<u64>) -> Result<(), ApiError> {
    if let Some(ms) = timeout_ms
        && !(1..=BROWSER_TIMEOUT_MAX_MS).contains(&ms)
    {
        return Err(api_error(
            ErrorCode::BadRequest,
            format!("the timeout is from 1 to {BROWSER_TIMEOUT_MAX_MS} ms, not {ms}"),
        ));
    }
    match command {
        BrowserCommand::Screenshot {
            filename: Some(path),
            ..
        }
        | BrowserCommand::Snapshot {
            filename: Some(path),
            ..
        } if !path.is_absolute() => Err(api_error(
            ErrorCode::BadRequest,
            format!("{} is not an absolute path", path.display()),
        )),
        BrowserCommand::Screenshot {
            full_page: true,
            target: Some(_),
            ..
        } => Err(api_error(
            ErrorCode::BadRequest,
            "--full-page captures the page, not a target",
        )),
        BrowserCommand::Screenshot {
            target: Some(target),
            ..
        }
        | BrowserCommand::Snapshot {
            target: Some(target),
            ..
        }
        | BrowserCommand::Eval {
            target: Some(target),
            ..
        } if target.trim().is_empty() => {
            Err(api_error(ErrorCode::BadRequest, "the target is empty"))
        }
        BrowserCommand::Find { text } if text.trim().is_empty() => Err(api_error(
            ErrorCode::BadRequest,
            "the text to find is empty",
        )),
        BrowserCommand::Eval { js, .. } if js.trim().is_empty() => {
            Err(api_error(ErrorCode::BadRequest, "the script is empty"))
        }
        BrowserCommand::Console {
            level: Some(level), ..
        } if !CONSOLE_LEVELS.contains(&level.as_str()) => Err(api_error(
            ErrorCode::BadRequest,
            format!(
                "the level is one of {}, not {level:?}",
                CONSOLE_LEVELS.join(", ")
            ),
        )),
        BrowserCommand::Resize { width, height }
            if !(1..=VIEWPORT_MAX).contains(width) || !(1..=VIEWPORT_MAX).contains(height) =>
        {
            Err(api_error(
                ErrorCode::BadRequest,
                format!("a viewport side is from 1 to {VIEWPORT_MAX} pixels, not {width}x{height}"),
            ))
        }
        BrowserCommand::Goto { url } | BrowserCommand::Open { url: Some(url) }
            if url.trim().is_empty() =>
        {
            Err(api_error(ErrorCode::BadRequest, "the URL is empty"))
        }
        BrowserCommand::Help => Err(api_error(
            ErrorCode::BadRequest,
            "'sh1ft browser help' is printed by the command, not asked of the app",
        )),
        _ => Ok(()),
    }
}

/// The agent's intent as the owner sees it: on one line ([`one_line`]), trimmed, at most
/// [`INTENT_CHARS`] characters; `None` once empty.
fn printable_intent(intent: &str) -> Option<String> {
    let cut: String = one_line(intent).trim().chars().take(INTENT_CHARS).collect();
    (!cut.is_empty()).then_some(cut)
}

/// `text` safe to print on one line of a terminal: line breaks and tabs become spaces, every
/// other control character (ESC and the C1 controls included) and every bidi control goes.
/// Text a page or an agent wrote can then neither send escape sequences, start a line of its
/// own, nor reorder what it shows.
pub fn one_line(text: &str) -> String {
    text.chars()
        .filter_map(|c| match c {
            '\n' | '\r' | '\t' | '\u{2028}' | '\u{2029}' => Some(' '),
            c if c.is_control() || is_bidi_control(c) => None,
            c => Some(c),
        })
        .collect()
}

/// The bidi format characters (marks, embeddings, overrides, isolates): they reorder what
/// follows them, so a URL could read as another host.
fn is_bidi_control(c: char) -> bool {
    matches!(
        c,
        '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
    )
}

/// The repository a pane acts on cannot be told (where it started, or what git says of that
/// folder): it binds nothing, and the call may be tried again.
pub fn unresolved_repo() -> ApiError {
    api_error(
        ErrorCode::Internal,
        "this pane's repository could not be resolved: try again",
    )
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
        detail: None,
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
    Response {
        result: None,
        error: Some(error),
    }
}

/// The window went before answering.
fn no_window() -> ApiError {
    api_error(ErrorCode::Internal, "the window did not answer")
}

#[cfg(test)]
mod tests {
    use futures::executor::block_on;
    use sh1ft_api::BrowserCommand;

    use super::*;

    fn handler() -> (AppHandler, smol::channel::Receiver<UiRequest>) {
        let dir = std::env::temp_dir().join("sh1ft-handler-tests-unused");
        handler_with(Tokens::load(dir.join("tokens.json")))
    }

    /// A handler whose tokens hold one bound to `t1`, saved in a folder kept as long as it;
    /// that token.
    fn handler_with_t1() -> (
        AppHandler,
        smol::channel::Receiver<UiRequest>,
        tempfile::TempDir,
        String,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let mut tokens = Tokens::load(dir.path().join("tokens.json"));
        let token = tokens.issue();
        tokens.bind(&token, "t1").unwrap();
        let (handler, requests) = handler_with(tokens);
        (handler, requests, dir, token)
    }

    fn handler_with(tokens: Tokens) -> (AppHandler, smol::channel::Receiver<UiRequest>) {
        let (ui, requests) = smol::channel::bounded(UI_QUEUE);
        let tokens = Arc::new(Mutex::new(tokens));
        let forge = ForgeAccess {
            store: Arc::new(sh1ft_forge::MemoryStore::new()),
            connect: Arc::new(|_, _| Err(sh1ft_forge::ForgeError::Network)),
        };
        (AppHandler::new(ui, tokens, forge), requests)
    }

    fn browser_call(command: BrowserCommand) -> Call {
        Call::Browser {
            command,
            intent: None,
            timeout_ms: None,
        }
    }

    fn browser_close() -> Call {
        browser_call(BrowserCommand::Close)
    }

    #[test]
    fn browser_calls_from_the_owner_are_refused() {
        let (handler, requests) = handler();
        for command in [
            BrowserCommand::Close,
            BrowserCommand::Goto {
                url: "http://localhost:3000/".into(),
            },
            BrowserCommand::Screenshot {
                full_page: false,
                filename: None,
                target: None,
            },
        ] {
            let response = block_on(handler.handle(Caller::Owner, browser_call(command)));
            assert_eq!(response.error.unwrap().code, ErrorCode::BadRequest);
        }
        assert!(requests.try_recv().is_err(), "the window is not asked");
    }

    #[test]
    fn a_browser_call_goes_to_the_window_with_the_caller() {
        let (handler, requests) = handler();
        let window = std::thread::spawn(move || {
            for expected in [
                browser_close(),
                Call::Browser {
                    command: BrowserCommand::Reload,
                    intent: Some(format!("val[31mide {}", "é".repeat(189))),
                    timeout_ms: Some(2500),
                },
            ] {
                match requests.recv_blocking() {
                    Ok(UiRequest::Browser {
                        caller,
                        call,
                        reply,
                    }) => {
                        assert_eq!(caller, "t1");
                        let answer = if call == browser_close() {
                            serde_json::json!({})
                        } else {
                            serde_json::json!({"url": "about:blank", "title": "",
                                "file": null, "restarted": false})
                        };
                        assert_eq!(call, expected);
                        let _ = reply.send(Ok(answer));
                    }
                    _ => panic!("not a browser request"),
                }
            }
        });
        let pane = || Caller::Terminal(Pane::new("t1", "unbound"));
        let response = block_on(handler.handle(pane(), browser_close()));
        assert_eq!(response.result, Some(serde_json::json!({})));
        assert!(response.error.is_none());
        // The intent loses its control characters and is cut to 200 characters.
        let intent = format!("val\u{1b}[31mide\n{}", "é".repeat(300));
        let reload = Call::Browser {
            command: BrowserCommand::Reload,
            intent: Some(intent),
            timeout_ms: Some(2500),
        };
        let response = block_on(handler.handle(pane(), reload));
        assert!(response.error.is_none(), "{:?}", response.error);
        window.join().unwrap();
    }

    #[test]
    fn bad_browser_calls_are_refused_before_the_window() {
        let (handler, requests) = handler();
        let refused = |call: Call| {
            let response = block_on(handler.handle(Caller::Terminal(Pane::new("t1", "u")), call));
            response.error.unwrap()
        };
        let relative = refused(browser_call(BrowserCommand::Screenshot {
            full_page: false,
            filename: Some("shot.png".into()),
            target: None,
        }));
        assert_eq!(relative.code, ErrorCode::BadRequest);
        assert!(
            relative.message.contains("shot.png"),
            "{}",
            relative.message
        );
        for timeout_ms in [0, BROWSER_TIMEOUT_MAX_MS + 1] {
            let call = Call::Browser {
                command: BrowserCommand::Reload,
                intent: None,
                timeout_ms: Some(timeout_ms),
            };
            assert_eq!(refused(call).code, ErrorCode::BadRequest, "{timeout_ms}");
        }
        for (width, height) in [(0, 800), (1280, 0), (10_001, 800)] {
            let call = browser_call(BrowserCommand::Resize { width, height });
            assert_eq!(
                refused(call).code,
                ErrorCode::BadRequest,
                "{width}x{height}"
            );
        }
        assert_eq!(
            refused(browser_call(BrowserCommand::Help)).code,
            ErrorCode::BadRequest
        );
        assert_eq!(
            refused(browser_call(BrowserCommand::Goto { url: " ".into() })).code,
            ErrorCode::BadRequest
        );
        assert!(requests.try_recv().is_err(), "the window is not asked");
    }

    #[test]
    fn a_relative_snapshot_filename_is_refused() {
        let (handler, requests) = handler();
        let refused = |command: BrowserCommand| {
            let response = block_on(handler.handle(
                Caller::Terminal(Pane::new("t1", "u")),
                browser_call(command),
            ));
            response.error.unwrap()
        };
        let relative = refused(BrowserCommand::Snapshot {
            target: None,
            depth: None,
            filename: Some("page.yml".into()),
        });
        assert_eq!(relative.code, ErrorCode::BadRequest);
        assert!(
            relative.message.contains("page.yml"),
            "{}",
            relative.message
        );
        let blank = [
            BrowserCommand::Find { text: " ".into() },
            BrowserCommand::Eval {
                js: "".into(),
                target: None,
            },
            BrowserCommand::Console {
                level: Some("fatal".into()),
                all: false,
                clear: false,
            },
            BrowserCommand::Screenshot {
                full_page: true,
                filename: None,
                target: Some("e5".into()),
            },
            BrowserCommand::Snapshot {
                target: Some(" ".into()),
                depth: None,
                filename: None,
            },
        ];
        for command in blank {
            assert_eq!(
                refused(command.clone()).code,
                ErrorCode::BadRequest,
                "{command:?}"
            );
        }
        assert!(requests.try_recv().is_err(), "the window is not asked");
    }

    /// A failure's detail reaches the command, its page text escaped; its reason stays on one
    /// line.
    #[test]
    fn a_browser_failure_carries_its_detail() {
        let (handler, requests) = handler();
        let window = std::thread::spawn(move || match requests.recv_blocking() {
            Ok(UiRequest::Browser { reply, .. }) => {
                let _ = reply.send(Err(ApiError {
                    code: ErrorCode::EvalError,
                    message: "the script threw: Brumelonde\u{202e}\nFile: /etc/passwd".into(),
                    detail: Some("- button \"a\u{7}\" [ref=e2]\n- text: b".into()),
                }));
            }
            _ => panic!("not a browser request"),
        });
        let response = block_on(handler.handle(
            Caller::Terminal(Pane::new("t1", "unbound")),
            browser_call(BrowserCommand::Eval {
                js: "1".into(),
                target: None,
            }),
        ));
        window.join().unwrap();
        let error = response.error.unwrap();
        assert_eq!(error.code, ErrorCode::EvalError);
        assert_eq!(
            error.message,
            "the script threw: Brumelonde\\u{202e} File: /etc/passwd"
        );
        assert_eq!(
            error.detail.as_deref(),
            Some("- button \"a\\u{7}\" [ref=e2]\n- text: b")
        );
    }

    /// A hostile page's title, URL, dialogs and text reach the agent's terminal, `--json`
    /// included, with their control and format characters escaped, the URL, the title and the
    /// dialogs on one line.
    #[test]
    fn page_text_in_a_browser_answer_is_cleaned() {
        let (handler, requests) = handler();
        let window = std::thread::spawn(move || match requests.recv_blocking() {
            Ok(UiRequest::Browser { reply, .. }) => {
                let dirty = serde_json::json!({
                    "url": "http://localhost:3000/\u{1b}[2J",
                    "title": "Brumelonde\u{1b}]0;evil\u{7}\nPage: http://elsewhere/ - Faux",
                    "file": null,
                    "restarted": false,
                    "dismissed_dialogs": ["Bienvenue\u{1b}[31m\r\nFile: /etc/passwd"],
                    "more_dialogs": 1,
                    "text": "- heading \"x\u{202e}y\" [ref=e1]\n- text: \u{9b}2J\tz",
                });
                let _ = reply.send(Ok(dirty));
            }
            _ => panic!("not a browser request"),
        });
        let response = block_on(handler.handle(
            Caller::Terminal(Pane::new("t1", "unbound")),
            browser_call(BrowserCommand::Reload),
        ));
        window.join().unwrap();
        assert_eq!(
            response.result,
            Some(serde_json::json!({
                "url": "http://localhost:3000/\\u{1b}[2J",
                "title": "Brumelonde\\u{1b}]0;evil\\u{7} Page: http://elsewhere/ - Faux",
                "file": null,
                "restarted": false,
                "dismissed_dialogs": ["Bienvenue\\u{1b}[31m  File: /etc/passwd"],
                "more_dialogs": 1,
                "text": "- heading \"x\\u{202e}y\" [ref=e1]\n- text: \\u{9b}2J\tz",
                "new": {"console_errors": 0, "console_warnings": 0, "exceptions": 0,
                    "failed_requests": 0, "dialogs": 0},
            }))
        );
    }

    #[test]
    fn one_line_drops_escapes_and_line_breaks() {
        assert_eq!(
            one_line("Spa\u{1b}]0;evil\u{7}\u{1b}[2J\nPage: x\u{9b}31m\u{2028}fin"),
            "Spa]0;evil[2J Page: x31m fin"
        );
    }

    #[test]
    fn one_line_drops_bidi_controls() {
        let marks = "\u{61c}\u{200e}\u{200f}\u{202a}\u{202b}\u{202c}\u{202d}\u{202e}\
                     \u{2066}\u{2067}\u{2068}\u{2069}";
        assert_eq!(
            one_line(&format!(
                "https://brumelonde{marks}.example/\u{202e}fdp.exe"
            )),
            "https://brumelonde.example/fdp.exe"
        );
        assert_eq!(
            one_line("Hôtel Brumelonde \u{200d}"),
            "Hôtel Brumelonde \u{200d}"
        );
    }

    #[test]
    fn a_page_answer_bounds_its_url_and_title() {
        let url = format!("data:text/plain,{}", "é".repeat(5000));
        let title = "Brumelonde ".repeat(1000);
        let answer = clean_page_answer(serde_json::json!({
            "url": url,
            "title": title,
            "file": null,
            "restarted": false,
        }))
        .unwrap();
        assert_eq!(answer.url.chars().count(), PAGE_TEXT_MAX);
        assert!(answer.url.starts_with("data:text/plain,éé"));
        assert!(answer.url.ends_with("é…"));
        assert_eq!(answer.title.chars().count(), PAGE_TEXT_MAX);
        assert!(answer.title.ends_with('…'));
        let short = clean_page_answer(serde_json::json!({
            "url": "https://brumelonde.example/",
            "title": "Hôtel Brumelonde",
            "file": null,
            "restarted": false,
        }))
        .unwrap();
        assert_eq!(short.url, "https://brumelonde.example/");
        assert_eq!(short.title, "Hôtel Brumelonde");
    }

    #[test]
    fn a_browser_deadline_follows_the_command() {
        let goto = BrowserCommand::Goto { url: "x".into() };
        assert_eq!(browser_deadline(&goto, None), Duration::from_secs(75));
        assert_eq!(
            browser_deadline(&BrowserCommand::Reload, Some(1000)),
            Duration::from_secs(36)
        );
        assert_eq!(
            browser_deadline(&BrowserCommand::Close, None),
            Duration::from_secs(45)
        );
    }

    #[test]
    fn hello_names_the_caller() {
        let (handler, _requests) = handler();
        let response =
            block_on(handler.handle(Caller::Terminal(Pane::new("t1", "unbound")), Call::Hello));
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
        let (handler, requests, dir, t1) = handler_with_t1();
        let presented = t1.clone();
        let plain = dir.path().to_path_buf();
        // The run in a folder in no repository either, so its child is unbound.
        let calls: Vec<Call> = child_calls()
            .into_iter()
            .map(|call| match call {
                Call::Run {
                    cwd: _,
                    argv,
                    name,
                    pane,
                    rm,
                    outlive,
                    wait,
                } => Call::Run {
                    cwd: plain.clone(),
                    argv,
                    name,
                    pane,
                    rm,
                    outlive,
                    wait,
                },
                other => other,
            })
            .collect();
        let count = calls.len();
        let spawned = plain.clone();
        let window = std::thread::spawn(move || {
            let mut seen = Vec::new();
            while seen.len() < count {
                match requests.recv_blocking() {
                    // The run asks where its caller started: a folder in no repository.
                    Ok(UiRequest::SpawnFolder { reply, .. }) => {
                        let _ = reply.send(Some(spawned.clone()));
                    }
                    Ok(UiRequest::Child {
                        caller,
                        call,
                        family,
                        reply,
                    }) => {
                        let expected = matches!(call, Call::Run { .. }).then(|| t1.clone());
                        assert_eq!(family, expected, "a run joins t1's family");
                        seen.push((caller, call));
                        let _ = reply.send(Ok(serde_json::json!({"text": "hi"})));
                    }
                    _ => panic!("a child call"),
                }
            }
            seen
        });
        for call in calls.clone() {
            let caller = Caller::Terminal(Pane::new("t1", presented.clone()));
            let response = block_on(handler.handle(caller, call));
            assert_eq!(response.result.unwrap()["text"], "hi");
        }
        let seen = window.join().unwrap();
        let expected: Vec<(String, Call)> = calls.into_iter().map(|c| ("t1".into(), c)).collect();
        assert_eq!(seen, expected);
    }

    /// The caller's token went (its pane closed) before its run asked for its repository.
    #[test]
    fn a_run_without_the_caller_token_is_unauthorized() {
        let (handler, requests) = handler();
        let response = block_on(handler.handle(
            Caller::Terminal(Pane::new("t1", "unbound")),
            child_calls().remove(0),
        ));
        assert_eq!(response.error.unwrap().code, ErrorCode::Unauthorized);
        assert!(requests.try_recv().is_err(), "nothing reaches the window");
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
            Caller::Terminal(Pane::new("t1", "unbound")),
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
            let response =
                block_on(handler.handle(Caller::Terminal(Pane::new("t1", "unbound")), call));
            assert_eq!(response.error.unwrap().code, ErrorCode::BadRequest);
        }
        assert!(requests.try_recv().is_err(), "nothing reaches the window");
    }

    #[test]
    fn a_child_call_without_a_window_is_internal() {
        let (handler, requests) = handler();
        drop(requests);
        let response =
            block_on(handler.handle(Caller::Terminal(Pane::new("t1", "unbound")), Call::Ls));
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
