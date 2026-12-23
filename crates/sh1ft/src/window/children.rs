//! The window's side of the `child.*` calls: a pane starts and drives its child terminals.
//!
//! Every call but `run` and `ls` names a child by address or name; it is resolved against the
//! panes first, then accepted only when it descends from the caller
//! ([`crate::workspace::Workspace::resolve_child`]), so nothing reaches the core for a stranger.

use std::collections::BTreeMap;

use futures::channel::oneshot;
use gpui::{AppContext, Context, Window};
use serde::Serialize;
use sh1ft_api::{ApiError, Call, ChildInfo, ErrorCode, LsResult, ReadResult, RunResult, WaitReply};
use sh1ft_hc::{Client, CoreEvent, HcError, RunRequest, TerminalInfo, WaitOutcome};

use super::{WorkspaceWindow, new_shell_env, run_with_token};
use crate::api::handlers::{CHILD_WAIT_SECONDS, unresolved_repo};
use crate::workspace::{LABEL, Pane};

type Reply = oneshot::Sender<Result<serde_json::Value, ApiError>>;

/// What a call does with a child whose program has ended.
#[derive(Clone, Copy, PartialEq)]
enum OnFinished {
    /// Asks the core all the same: its screen and exit stay readable.
    Ask,
    /// Refuses: there is nothing left to type into.
    Refuse,
    /// Succeeds without the core: it has stopped already.
    Done,
}

/// A `child.run` call, its core request built.
struct ChildRun {
    request: RunRequest,
    /// Opens it in the caller's task, without selecting that task.
    pane: bool,
    /// Answers once it stops working.
    wait: bool,
    /// The caller's token, whose family its token joins: the family's one repository.
    family: String,
}

/// What a `child.*` call answers when it has nothing to say but that it was done.
#[derive(Serialize)]
struct Done {}

impl WorkspaceWindow {
    /// Answers a `child.*` call from the terminal `caller` on `reply`; a run's child token joins
    /// the family of the caller's token `family`, which the handler checked.
    pub(super) fn child_call(
        &mut self,
        caller: String,
        call: Call,
        family: Option<String>,
        reply: Reply,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match call {
            Call::Run {
                cwd,
                argv,
                name,
                pane,
                rm,
                outlive,
                wait,
            } => {
                // The handler names the family of every run: a run without one starts nothing.
                let Some(family) = family else {
                    let _ = reply.send(Err(unresolved_repo()));
                    return;
                };
                let run = ChildRun {
                    request: RunRequest {
                        argv,
                        name,
                        cwd: Some(cwd),
                        labels: BTreeMap::from([(LABEL.into(), "1".into())]),
                        parent: Some(caller.clone()),
                        outlive_parent: outlive,
                        rm,
                        ..RunRequest::default()
                    },
                    pane,
                    wait,
                    family,
                };
                self.run_child(caller, run, reply, window, cx);
            }
            Call::Ls => {
                let children = self
                    .workspace
                    .descendants(&caller)
                    .into_iter()
                    .map(child_of_pane)
                    .collect();
                let _ = reply.send(to_json(LsResult { children }));
            }
            Call::Read { child, lines } => {
                self.drive(
                    &caller,
                    &child,
                    OnFinished::Ask,
                    reply,
                    cx,
                    move |c, t| async move {
                        let text = c.read(&t, lines).await?;
                        Ok(ReadResult { text })
                    },
                );
            }
            Call::Wait { child } => {
                self.drive(
                    &caller,
                    &child,
                    OnFinished::Ask,
                    reply,
                    cx,
                    |c, t| async move { Ok(wait_reply(c.wait(&t, CHILD_WAIT_SECONDS).await?)) },
                );
            }
            Call::Send { child, text } => {
                self.drive(
                    &caller,
                    &child,
                    OnFinished::Refuse,
                    reply,
                    cx,
                    |c, t| async move { c.send(&t, &text).await.map(|()| Done {}) },
                );
            }
            Call::Interrupt { child } => {
                self.drive(
                    &caller,
                    &child,
                    OnFinished::Refuse,
                    reply,
                    cx,
                    |c, t| async move { c.interrupt(&t).await.map(|()| Done {}) },
                );
            }
            Call::Stop { child } => {
                self.drive(
                    &caller,
                    &child,
                    OnFinished::Done,
                    reply,
                    cx,
                    |c, t| async move { c.kill(&t).await.map(|()| Done {}) },
                );
            }
            Call::Hello
            | Call::DiffShow { .. }
            | Call::DiffGet { .. }
            | Call::MrOpen { .. }
            | Call::Browser { .. } => {
                let _ = reply.send(Err(ApiError {
                    code: ErrorCode::BadRequest,
                    message: "not a child call".into(),
                    detail: None,
                }));
            }
        }
    }

    /// Resolves `child` for `caller` and, once it is a descendant, runs `act` with the core
    /// client and its address off the main thread; the answer goes on `reply`.
    fn drive<T, Fut>(
        &self,
        caller: &str,
        child: &str,
        on_finished: OnFinished,
        reply: Reply,
        cx: &mut Context<Self>,
        act: impl FnOnce(Client, String) -> Fut,
    ) where
        T: Serialize,
        Fut: Future<Output = Result<T, HcError>> + Send + 'static,
    {
        let address = match self.workspace.resolve_child(caller, child) {
            Ok(address) => address,
            Err(code) => {
                let _ = reply.send(Err(ApiError {
                    code,
                    message: format!("{child} is not a child of this pane"),
                    detail: None,
                }));
                return;
            }
        };
        if !self.workspace.runs(&address) {
            match on_finished {
                OnFinished::Ask => {}
                OnFinished::Refuse => {
                    let _ = reply.send(Err(ApiError {
                        code: ErrorCode::BadRequest,
                        message: format!("{child} has finished"),
                        detail: None,
                    }));
                    return;
                }
                OnFinished::Done => {
                    let _ = reply.send(to_json(Done {}));
                    return;
                }
            }
        }
        let work = act(self.client.clone(), address);
        cx.background_spawn(async move {
            let _ = reply.send(work.await.map_err(core_error).and_then(to_json));
        })
        .detach();
    }

    /// Starts a child of `caller`, with a pane's environment and its own token, in the caller's
    /// family.
    fn run_child(
        &mut self,
        caller: String,
        run: ChildRun,
        reply: Reply,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The quit has listed the terminals it stops: one started now would outlive it.
        if self.quitting {
            let _ = reply.send(Err(ApiError {
                code: ErrorCode::Internal,
                message: "sh1ft is quitting".into(),
                detail: None,
            }));
            return;
        }
        let ChildRun {
            mut request,
            pane,
            wait,
            family,
        } = run;
        let (env, issued) = new_shell_env(cx);
        request.env = env;
        let client = self.client.clone();
        let generation = self.generation;
        let snapshots = self.workspace.snapshots();
        cx.spawn_in(window, async move |this, cx| {
            let info = match run_with_token(&client, request, issued, Some(family)).await {
                Ok(info) => info,
                Err(error) => {
                    let _ = reply.send(Err(core_error(error)));
                    return;
                }
            };
            let _ = this.update_in(cx, |w, window, cx| {
                // An answer from a core the window has since left: its record means nothing.
                if w.generation != generation {
                    return;
                }
                // The record the run returned, applied as its `created` event would be, so a
                // call naming the child right after this answer finds it.
                let mut apply = false;
                w.select_with(window, cx, |ws| {
                    apply = ws.child_started(&info.address, &caller, pane, snapshots);
                });
                if apply {
                    w.on_event(generation, &CoreEvent::Created(info.clone()), window, cx);
                }
            });
            let child = child_of_info(&info, &caller);
            // A wait that fails still answers with the child: the caller can wait again.
            let wait = if wait {
                client
                    .wait(&info.address, CHILD_WAIT_SECONDS)
                    .await
                    .ok()
                    .map(wait_reply)
            } else {
                None
            };
            let _ = reply.send(to_json(RunResult { child, wait }));
        })
        .detach();
    }
}

/// The state a child shows: the status word it reports while it runs, else `running`;
/// `finished` once its program ended.
fn child_state(finished: bool, status: Option<&str>) -> String {
    match (finished, status) {
        (true, _) => "finished",
        (false, Some(word)) => word,
        (false, None) => "running",
    }
    .to_owned()
}

fn child_of_pane(pane: &Pane) -> ChildInfo {
    ChildInfo {
        address: pane.address.clone(),
        name: pane.name.clone(),
        agent: pane.agent,
        state: child_state(
            pane.finished,
            pane.status.as_ref().map(|s| s.state.as_str()),
        ),
        exit_code: pane.exit_code,
        parent: pane.parent.clone().unwrap_or_default(),
    }
}

/// A child just started, from the core's record: an agent once it reports a status or runs a
/// known agent program, as [`Pane::agent`] says.
fn child_of_info(info: &TerminalInfo, caller: &str) -> ChildInfo {
    let finished = info.state == "finished";
    ChildInfo {
        address: info.address.clone(),
        name: info.name.clone(),
        agent: info.status.is_some()
            || info
                .foreground
                .as_ref()
                .is_some_and(|f| crate::workspace::is_agent_program(&f.name)),
        state: child_state(finished, info.status.as_ref().map(|s| s.state.as_str())),
        exit_code: info.exit_code,
        parent: caller.to_owned(),
    }
}

fn wait_reply(outcome: WaitOutcome) -> WaitReply {
    WaitReply {
        working: outcome.working,
        state: outcome.state,
        exit_code: outcome.exit_code,
        output: outcome.output,
    }
}

/// A core refusal of the request as given (a name taken, a blocked agent) is `BadRequest`; a
/// lost or silent core is `Internal`.
fn core_error(error: HcError) -> ApiError {
    let code = match error {
        HcError::Rpc { .. } => ErrorCode::BadRequest,
        _ => ErrorCode::Internal,
    };
    ApiError {
        code,
        message: error.to_string(),
        detail: None,
    }
}

fn to_json(result: impl Serialize) -> Result<serde_json::Value, ApiError> {
    serde_json::to_value(result).map_err(|error| ApiError {
        code: ErrorCode::Internal,
        message: error.to_string(),
        detail: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_child_shows_its_status_word_while_it_runs() {
        assert_eq!(child_state(false, Some("blocked")), "blocked");
        assert_eq!(child_state(false, None), "running");
        assert_eq!(child_state(true, Some("working")), "finished");
        assert_eq!(child_state(true, None), "finished");
    }

    #[test]
    fn a_core_refusal_is_the_callers_and_a_lost_core_is_internal() {
        let refused = core_error(HcError::Rpc {
            kind: "blocked".into(),
            message: "waiting on a dialog".into(),
            hint: String::new(),
        });
        assert_eq!(refused.code, ErrorCode::BadRequest);
        assert!(refused.message.contains("waiting on a dialog"));
        assert_eq!(core_error(HcError::Closed).code, ErrorCode::Internal);
    }

    #[test]
    fn done_is_an_empty_object() {
        assert_eq!(to_json(Done {}).unwrap(), serde_json::json!({}));
    }
}
