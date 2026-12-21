//! The window's side of the task browsers: one headless Chromium per task, started by its
//! first call, stopped when idle or to make room, ended when its task closes or sh1ft quits.
//!
//! Every Chromium call and every folder deletion runs off the UI thread. The ends and starts
//! of one task follow each other: a start waits for the task's previous end, so a close
//! followed at once by a new start never has its fresh profile deleted. An end is never
//! dropped halfway: it runs on a detached task until done, and only a receiver waits on it.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::FutureExt;
use futures::channel::oneshot;
use futures::future::{self, Shared};
use gpui::{AppContext, Context, Task};
use sh1ft_api::{ApiError, BrowserCommand, Call, ErrorCode};
use sh1ft_browser::fleet::{self, Ending, Use};
use sh1ft_browser::{Browser, BrowserError, Queue, Viewport, launch};

use super::WorkspaceWindow;
use crate::core::run_dir;
use crate::workspace::Workspace;

type Reply = oneshot::Sender<Result<serde_json::Value, ApiError>>;

/// Done once the work it stands for has ended, whoever waits on it or not.
type Done = Shared<oneshot::Receiver<()>>;

/// A browser on its way up, shared by every call that asks for it meanwhile.
type Starting = Shared<Task<Result<Arc<Browser>, BrowserError>>>;

/// At most this many browsers live at once: a new one stops the one idle the longest first.
const CAP: usize = 4;
/// A browser off screen with no command and no owner input for this long is stopped.
const IDLE: Duration = Duration::from_secs(15 * 60);
/// How often the idle browsers are looked for, while one lives.
const IDLE_TICK: Duration = Duration::from_secs(60);
/// How long a quit waits for the browsers to end: one end takes at most 5 s for Chromium, then
/// 5 s for its helpers, and they all end side by side.
pub(super) const END_TIMEOUT: Duration = Duration::from_secs(12);

/// A task's browser and what the window keeps about it. Kept after Chromium ended (a crash, an
/// idle stop): the next call starts it again and says "restarted", and closing the task still
/// deletes the profile.
pub struct BrowserSlot {
    pub(super) browser: Arc<Browser>,
    #[expect(dead_code, reason = "the owner's input goes through it (Task 11)")]
    pub(super) queue: Queue,
    pub(super) last_used: Instant,
    #[expect(
        dead_code,
        reason = "the agent and owner commands append to it (Tasks 10-12)"
    )]
    pub(super) history: Vec<Gesture>,
    /// Started again on the kept profile after the previous one ended: the next answer says so.
    #[expect(dead_code, reason = "the next browser answer reports it (Task 10)")]
    pub(super) restarted: bool,
    /// Its end has started (an idle stop, an eviction): it no longer counts as live, and the
    /// next call starts it again once that end is over.
    pub(super) stopping: bool,
}

/// One command on a task's browser, by an agent or the owner, as the pane draws it.
#[expect(dead_code, reason = "the browser pane draws the history (Task 12)")]
pub struct Gesture {
    /// The terminal of the agent that sent it; `None` for the owner.
    pub agent: Option<String>,
    /// What it did, in a few words: `goto /login`.
    pub words: String,
    pub intent: Option<String>,
    pub at: Instant,
    pub result: GestureResult,
}

#[expect(dead_code, reason = "the browser pane draws the history (Task 12)")]
pub enum GestureResult {
    Running,
    Done,
    Failed(String),
}

/// The browsers' work in progress, by task key, and what the window needs to start one.
#[derive(Default)]
pub struct BrowserWork {
    starting: HashMap<String, Starting>,
    /// The last end of each task's browser, which its next start waits for.
    ending: HashMap<String, Done>,
    /// The launch's sweep of the folders of tasks gone: every start waits for it.
    swept: Option<Done>,
    /// Stops the idle browsers now and then, while one lives.
    idle: Option<Task<()>>,
    /// The Chromium to run; `None` is the one inside the app bundle.
    chromium: Option<PathBuf>,
}

impl BrowserWork {
    /// With a run folder, deletes off the UI thread the browser folders of every task not in
    /// `ws`; every start waits for that sweep.
    pub fn at_launch(
        ws: &Workspace,
        run: Option<PathBuf>,
        cx: &mut Context<WorkspaceWindow>,
    ) -> BrowserWork {
        let swept = run.map(|run| {
            let live: HashSet<String> = ws.tabs.iter().map(|t| t.key.clone()).collect();
            let (done, finished) = oneshot::channel::<()>();
            cx.background_spawn(async move {
                fleet::sweep(&run, &live);
                drop(done);
            })
            .detach();
            finished.shared()
        });
        BrowserWork {
            swept,
            ..BrowserWork::default()
        }
    }

    /// Forgets the ends and starts that are over.
    fn prune(&mut self) {
        self.ending
            .retain(|_, done| done.clone().now_or_never().is_none());
        self.starting
            .retain(|_, start| start.clone().now_or_never().is_none());
    }
}

/// The browser to stop before one more starts: the one idle the longest among the live ones
/// (`uses`), once they and the starts under way (`starting`) fill the cap.
fn to_evict(uses: &[Use], starting: usize, cap: usize) -> Option<String> {
    if uses.len() + starting < cap {
        return None;
    }
    fleet::evict_for(uses, uses.len())
}

/// The key of the task `terminal` belongs to: its tab's, else, for a child on no layout, the
/// tab of its nearest ancestor in a task.
pub fn task_key(ws: &Workspace, terminal: &str) -> Option<String> {
    let tab = match ws.tab_of(terminal) {
        Some(tab) => tab,
        None => {
            let id = ws.task_of_child(terminal)?;
            ws.tabs.iter().find(|t| t.id == id)?
        }
    };
    Some(tab.key.clone())
}

impl WorkspaceWindow {
    /// Runs the task browsers on `exe` instead of the app bundle's Chromium.
    pub fn set_chromium(&mut self, exe: PathBuf) {
        self.browser_work.chromium = Some(exe);
    }

    /// The key of the task `terminal` acts for (see [`task_key`]).
    pub fn caller_task(&self, terminal: &str) -> Option<String> {
        task_key(&self.workspace, terminal)
    }

    fn browser_run(&self) -> Option<PathBuf> {
        self.settings.core.as_ref().map(|core| run_dir(&core.paths))
    }

    /// The browser of `task`, started when it has none or its Chromium ended (then on the kept
    /// profile, and the slot says `restarted`). Starting one past the cap stops the browser
    /// idle the longest first.
    pub fn browser_for(
        &mut self,
        task: &str,
        cx: &mut Context<Self>,
    ) -> Task<Result<Arc<Browser>, BrowserError>> {
        self.browser_work.prune();
        if let Some(slot) = self.browsers.get_mut(task)
            && !slot.stopping
            && !slot.browser.exited()
        {
            slot.last_used = Instant::now();
            return Task::ready(Ok(slot.browser.clone()));
        }
        if let Some(start) = self.browser_work.starting.get(task) {
            return cx.foreground_executor().spawn(start.clone());
        }
        if self.quitting {
            return Task::ready(Err(BrowserError::Refused("sh1ft is quitting".into())));
        }
        let Some(run) = self.browser_run() else {
            return Task::ready(Err(BrowserError::Launch(
                "this window has no run folder".into(),
            )));
        };
        let profile = match fleet::profile_dir(&run, task) {
            Ok(profile) => profile,
            Err(error) => return Task::ready(Err(error)),
        };
        // An ended or stopping Chromium is reaped first; its profile stays for the new one.
        let restarted = match self.browsers.remove(task) {
            Some(ended) => {
                // A stopping one's end is already under way, and the start waits for it.
                if !ended.stopping {
                    self.end_browser(task, ended.browser, Ending::Crash, cx);
                }
                true
            }
            None => false,
        };
        let starting = self.browser_work.starting.len();
        if let Some(evicted) = to_evict(&self.browser_uses(), starting, CAP) {
            let _ = self.stop_browser(&evicted, cx);
        }
        let waits: Vec<Done> = [
            self.browser_work.swept.clone(),
            self.browser_work.ending.get(task).cloned(),
        ]
        .into_iter()
        .flatten()
        .collect();
        let chromium = self.browser_work.chromium.clone();
        let task = task.to_owned();
        let key = task.clone();
        let start = cx.spawn(async move |this, cx| {
            future::join_all(waits).await;
            let started = cx
                .background_spawn(async move {
                    let exe = chromium.map_or_else(launch::locate, Ok)?;
                    fleet::prepare(&run.join("browser"))?;
                    if let Some(task_dir) = profile.parent() {
                        fleet::prepare(task_dir)?;
                    }
                    Browser::start(&exe, &profile, Viewport::DEFAULT).await
                })
                .await
                .map(Arc::new)?;
            this.update(cx, |w, cx| w.adopt_browser(&task, started, restarted, cx))
                .unwrap_or(Err(BrowserError::Closed))
        });
        let start = start.shared();
        self.browser_work.starting.insert(key, start.clone());
        cx.foreground_executor().spawn(start)
    }

    /// Takes in a browser just started, unless its task closed or sh1ft quits meanwhile: then
    /// it ends at once.
    fn adopt_browser(
        &mut self,
        task: &str,
        browser: Arc<Browser>,
        restarted: bool,
        cx: &mut Context<Self>,
    ) -> Result<Arc<Browser>, BrowserError> {
        if self.quitting || self.workspace.tab_by_key(task).is_none() {
            self.end_browser(task, browser, Ending::Normal, cx);
            return Err(BrowserError::Closed);
        }
        self.browsers.insert(
            task.to_owned(),
            BrowserSlot {
                queue: browser.queue().clone(),
                browser: browser.clone(),
                last_used: Instant::now(),
                history: Vec::new(),
                restarted,
                stopping: false,
            },
        );
        // Starts that ran side by side may have passed the cap together: the others make room.
        loop {
            let others: Vec<Use> = self
                .browser_uses()
                .into_iter()
                .filter(|u| u.task != task)
                .collect();
            let Some(evicted) = fleet::evict_for(&others, CAP) else {
                break;
            };
            if !self.stop_browser(&evicted, cx) {
                break;
            }
        }
        self.watch_idle(cx);
        Ok(browser)
    }

    /// Stops `task`'s browser as a crash would: its profile stays for the next call, which
    /// starts it again. False when it has none, or its end already started.
    fn stop_browser(&mut self, task: &str, cx: &mut Context<Self>) -> bool {
        let Some(slot) = self.browsers.get_mut(task) else {
            return false;
        };
        if slot.stopping {
            return false;
        }
        slot.stopping = true;
        let browser = slot.browser.clone();
        self.end_browser(task, browser, Ending::Crash, cx);
        true
    }

    /// The browsers whose Chromium still runs, for the cap and the idle stop. None is on screen
    /// before the browser pane exists.
    fn browser_uses(&self) -> Vec<Use> {
        self.browsers
            .iter()
            .filter(|(_, slot)| !slot.stopping && !slot.browser.exited())
            .map(|(task, slot)| Use {
                task: task.clone(),
                last_used: slot.last_used,
                on_screen: false,
            })
            .collect()
    }

    /// Ends `browser` on a detached task, after the task's previous end, and records this end
    /// as the one its next start waits for.
    fn end_browser(
        &mut self,
        task: &str,
        browser: Arc<Browser>,
        ending: Ending,
        cx: &mut Context<Self>,
    ) {
        let previous = self.browser_work.ending.get(task).cloned();
        let profile = self
            .browser_run()
            .and_then(|run| fleet::profile_dir(&run, task).ok());
        let (done, finished) = oneshot::channel::<()>();
        cx.background_spawn(async move {
            if let Some(previous) = previous {
                let _ = previous.await;
            }
            match profile {
                Some(profile) => fleet::end(&browser, ending, &profile).await,
                None => browser.close().await,
            }
            drop(done);
        })
        .detach();
        self.browser_work
            .ending
            .insert(task.to_owned(), finished.shared());
    }

    /// Ends the browser of `task`, if it has one, as a normal end: its profile is deleted.
    fn end_task_browser(&mut self, task: &str, cx: &mut Context<Self>) -> Option<Done> {
        let slot = self.browsers.remove(task)?;
        self.end_browser(task, slot.browser, Ending::Normal, cx);
        self.browser_work.ending.get(task).cloned()
    }

    /// Ends the browsers of the tasks that closed.
    pub(super) fn end_closed_tasks_browsers(&mut self, cx: &mut Context<Self>) {
        let closed: Vec<String> = self
            .browsers
            .keys()
            .filter(|task| self.workspace.tab_by_key(task).is_none())
            .cloned()
            .collect();
        for task in closed {
            self.end_task_browser(&task, cx);
        }
    }

    /// Starts every browser's normal end, and returns what to wait for: those ends, the ones
    /// already under way, and the starts in progress (which end their browser once up). Called
    /// again until it returns nothing, so a browser that comes up meanwhile ends too.
    pub(super) fn end_every_browser(&mut self, cx: &mut Context<Self>) -> Vec<Done> {
        let tasks: Vec<String> = self.browsers.keys().cloned().collect();
        for task in tasks {
            self.end_task_browser(&task, cx);
        }
        self.browser_work.prune();
        let starts = self.browser_work.starting.values().map(|start| {
            let (done, finished) = oneshot::channel::<()>();
            let start = start.clone();
            cx.foreground_executor()
                .spawn(async move {
                    let _ = start.await;
                    drop(done);
                })
                .detach();
            finished.shared()
        });
        let mut waits: Vec<Done> = starts.collect();
        waits.extend(self.browser_work.ending.values().cloned());
        waits
    }

    /// Stops the idle browsers every [`IDLE_TICK`] as a crash would (profile kept, the next
    /// call starts it again), while one lives.
    fn watch_idle(&mut self, cx: &mut Context<Self>) {
        if self.browser_work.idle.is_some() {
            return;
        }
        let idle = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(IDLE_TICK).await;
                let more = this.update(cx, |w, cx| w.stop_idle_browsers(cx));
                if !more.unwrap_or(false) {
                    break;
                }
            }
        });
        self.browser_work.idle = Some(idle);
    }

    /// Stops the browsers idle for [`IDLE`]; whether one still lives.
    fn stop_idle_browsers(&mut self, cx: &mut Context<Self>) -> bool {
        let uses = self.browser_uses();
        for task in fleet::idle_to_stop(&uses, Instant::now(), IDLE) {
            let _ = self.stop_browser(&task, cx);
        }
        let lives = !self.browser_uses().is_empty();
        if !lives {
            self.browser_work.idle = None;
        }
        lives
    }

    /// Answers a `browser` call from the terminal `caller`, on its own task's browser only.
    pub(super) fn browser_call(
        &mut self,
        caller: String,
        call: Call,
        reply: Reply,
        cx: &mut Context<Self>,
    ) {
        let Some(task) = self.caller_task(&caller) else {
            let _ = reply.send(Err(ApiError {
                code: ErrorCode::Internal,
                message: "this pane's task could not be resolved: try again".into(),
            }));
            return;
        };
        match call {
            Call::Browser {
                command: BrowserCommand::Close,
            } => {
                let closed = self.close_browser(&task, cx);
                cx.background_spawn(async move {
                    let _ = closed.await;
                    let _ = reply.send(Ok(serde_json::json!({})));
                })
                .detach();
            }
            _ => {
                let _ = reply.send(Err(ApiError {
                    code: ErrorCode::BadRequest,
                    message: "not a browser call".into(),
                }));
            }
        }
    }

    /// Ends `task`'s browser normally (its profile deleted): at once, or once a start in
    /// progress is over. Dropping what it returns cancels nothing: the close runs on a detached
    /// task. A call for that task right after gets a new browser, once this end is done.
    pub fn close_browser(&mut self, task: &str, cx: &mut Context<Self>) -> Done {
        self.browser_work.prune();
        let Some(start) = self.browser_work.starting.get(task).cloned() else {
            return self.end_task_browser(task, cx).unwrap_or_else(done_now);
        };
        let task = task.to_owned();
        let (done, finished) = oneshot::channel::<()>();
        cx.spawn(async move |this, cx| {
            let _ = start.await;
            let ended = this
                .update(cx, |w, cx| w.end_task_browser(&task, cx))
                .ok()
                .flatten();
            if let Some(ended) = ended {
                let _ = ended.await;
            }
            drop(done);
        })
        .detach();
        finished.shared()
    }
}

/// A wait that is already over.
fn done_now() -> Done {
    let (done, finished) = oneshot::channel::<()>();
    drop(done);
    finished.shared()
}

#[cfg(test)]
mod tests {
    use super::*;
    use sh1ft_hc::{CoreEvent, TerminalInfo};

    fn terminal(address: &str, parent: Option<&str>) -> TerminalInfo {
        TerminalInfo {
            address: address.into(),
            state: "live".into(),
            pid: Some(100),
            labels: [(crate::workspace::LABEL.to_owned(), "1".to_owned())].into(),
            parent: parent.map(str::to_owned),
            die_with_parent: parent.is_some(),
            ..TerminalInfo::default()
        }
    }

    fn uses(list: &[(&str, u64)]) -> Vec<Use> {
        let now = Instant::now() + Duration::from_secs(3600);
        list.iter()
            .map(|&(task, idle_secs)| Use {
                task: task.to_owned(),
                last_used: now - Duration::from_secs(idle_secs),
                on_screen: false,
            })
            .collect()
    }

    /// The starts under way count toward the cap; only a live browser is ever chosen.
    #[test]
    fn starts_under_way_count_toward_the_cap() {
        let three = uses(&[("a", 30), ("b", 20), ("c", 10)]);
        assert_eq!(to_evict(&three, 0, CAP), None, "room for a fourth");
        assert_eq!(to_evict(&three, 1, CAP).as_deref(), Some("a"));
        assert_eq!(to_evict(&three[..2], 2, CAP).as_deref(), Some("a"));
        assert_eq!(to_evict(&[], CAP, CAP), None, "nothing live to stop");
    }

    #[test]
    fn caller_task_of_a_child_is_its_parents() {
        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![
            terminal("t1", None),
            terminal("t2", None),
        ]));
        ws.apply(&CoreEvent::Created(terminal("c1", Some("t1"))));
        ws.apply(&CoreEvent::Created(terminal("g1", Some("c1"))));
        let key_of = |address: &str| ws.tab_of(address).map(|t| t.key.clone());
        let (one, two) = (key_of("t1").unwrap(), key_of("t2").unwrap());
        assert_ne!(one, two);

        assert_eq!(task_key(&ws, "t1").as_deref(), Some(one.as_str()));
        assert_eq!(task_key(&ws, "t2").as_deref(), Some(two.as_str()));
        assert_eq!(task_key(&ws, "c1").as_deref(), Some(one.as_str()));
        assert_eq!(task_key(&ws, "g1").as_deref(), Some(one.as_str()));
        assert_eq!(task_key(&ws, "nobody"), None);

        // Ended well, a child leaves every task: its root ancestor's still names it.
        ws.apply(&CoreEvent::Finished {
            terminal: "g1".into(),
            exit_code: Some(0),
        });
        assert!(ws.tab_of("g1").is_none(), "on no layout");
        assert_eq!(task_key(&ws, "g1").as_deref(), Some(one.as_str()));
    }
}
