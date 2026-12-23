//! The window's side of the task browsers: one headless Chromium per task, started by its
//! first call, stopped when idle or to make room, ended when its task closes or sh1ft quits.
//!
//! Every Chromium call and every folder deletion runs off the UI thread. The ends and starts
//! of one task follow each other: a start waits for the task's previous end, so a close
//! followed at once by a new start never has its fresh profile deleted. An end is never
//! dropped halfway: it runs on a detached task until done, and only a receiver waits on it.

use std::collections::{HashMap, HashSet, VecDeque, hash_map};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::FutureExt;
use futures::channel::oneshot;
use futures::future::{self, Shared};
use gpui::{AppContext, Context, Entity, Focusable, RenderImage, Task, Window};
use sh1ft_api::{ApiError, BROWSER_TIMEOUT_MS, BrowserCommand, BrowserResult, Call, ErrorCode};
use sh1ft_browser::fleet::{self, Ending, Use};
use sh1ft_browser::{
    Browser, BrowserError, Control, Navigation, PageInfo, TaskRecord, Viewport, launch,
};

use super::WorkspaceWindow;
use crate::browser::overlay::Overlay;
use crate::browser::view::{BrowserView, BrowserViewEvent};
use crate::browser::{browser_leaf, browser_target};
use crate::core::run_dir;
use crate::diff::review::sanitize;
use crate::sections::{self, task_title};
use crate::sidebar::{BrowserMark, browser_mark};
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
    pub(super) last_used: Instant,
    pub(super) history: History,
    /// Started again on the kept profile after the previous one ended: the next answer says so.
    pub(super) restarted: bool,
    /// Its end has started (an idle stop, an eviction): it no longer counts as live, and the
    /// next call starts it again once that end is over.
    pub(super) stopping: bool,
    /// The page as it looked after the latest agent gesture, for the sidebar's row.
    thumbnail: Thumbnail<Arc<RenderImage>>,
}

/// A browser's one thumbnail. It leaves the atlas when a newer one replaces it or when its
/// slot goes (a restart, an end): a stopped or crashed browser keeps it unseen until then.
struct Thumbnail<T> {
    image: Option<T>,
    /// The latest capture asked for: an older one that answers late is refused.
    asked: u64,
}

impl<T> Default for Thumbnail<T> {
    fn default() -> Self {
        Thumbnail {
            image: None,
            asked: 0,
        }
    }
}

impl<T> Thumbnail<T> {
    /// A new capture's number.
    fn ask(&mut self) -> u64 {
        self.asked += 1;
        self.asked
    }

    /// Keeps `image` if it is the latest asked for, with the one it replaces; else gives it
    /// back.
    fn adopt(&mut self, asked: u64, image: T) -> Result<Option<T>, T> {
        if asked == self.asked {
            Ok(self.image.replace(image))
        } else {
            Err(image)
        }
    }
}

/// How many gestures a browser's history keeps: the oldest go first.
const HISTORY_CAP: usize = 200;

/// A browser's latest gestures, oldest first, at most [`HISTORY_CAP`]. Each gesture has an
/// id that stays its own while older ones go.
#[derive(Default)]
pub struct History {
    pub(super) entries: VecDeque<Gesture>,
    /// How many gestures went: the id of `entries[0]`.
    dropped: u64,
}

impl History {
    /// Appends `gesture`, dropping the oldest past the cap; its id.
    fn push(&mut self, gesture: Gesture) -> u64 {
        if self.entries.len() == HISTORY_CAP {
            self.entries.pop_front();
            self.dropped += 1;
        }
        self.entries.push_back(gesture);
        self.dropped + self.entries.len() as u64 - 1
    }

    /// The gesture `id`, unless it went.
    fn get_mut(&mut self, id: u64) -> Option<&mut Gesture> {
        let index = usize::try_from(id.checked_sub(self.dropped)?).ok()?;
        self.entries.get_mut(index)
    }
}

/// One command on a task's browser, by an agent or the owner, as the pane draws it.
pub struct Gesture {
    /// The terminal of the agent that sent it; `None` for the owner.
    pub agent: Option<String>,
    /// What it did, in a few words: `goto /login`.
    pub words: String,
    pub intent: Option<String>,
    #[expect(
        dead_code,
        reason = "the unfolded history list shows each gesture's time"
    )]
    pub at: Instant,
    pub result: GestureResult,
}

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
    /// Thumbnails kept, and dropped from the atlas: for the checks.
    thumbnails_taken: u64,
    thumbnails_dropped: u64,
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
        let (profile, counters) = match fleet::profile_dir(&run, task)
            .and_then(|profile| Ok((profile, fleet::counters_path(&run, task)?)))
        {
            Ok(paths) => paths,
            Err(error) => return Task::ready(Err(error)),
        };
        // An ended or stopping Chromium is reaped first; its profile stays for the new one.
        let restarted = match self.browsers.remove(task) {
            Some(mut ended) => {
                self.forget_thumbnail(&mut ended, cx);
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
                    // Until the window keeps one record per task, each start opens one.
                    let record = Arc::new(TaskRecord::open(counters));
                    Browser::start(&exe, &profile, Viewport::DEFAULT, record).await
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
                browser: browser.clone(),
                last_used: Instant::now(),
                history: History::default(),
                restarted,
                stopping: false,
                thumbnail: Thumbnail::default(),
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
        self.browsers_changed(cx);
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
        self.browsers_changed(cx);
        true
    }

    /// The browsers whose Chromium still runs, for the cap and the idle stop; one whose pane
    /// is shown is on screen.
    fn browser_uses(&self) -> Vec<Use> {
        self.browsers
            .iter()
            .filter(|(_, slot)| !slot.stopping && !slot.browser.exited())
            .map(|(task, slot)| Use {
                task: task.clone(),
                last_used: slot.last_used,
                on_screen: self.browsers_shown.contains(task),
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
        let mut slot = self.browsers.remove(task)?;
        self.forget_thumbnail(&mut slot, cx);
        self.end_browser(task, slot.browser, Ending::Normal, cx);
        self.browsers_changed(cx);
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
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(task) = self.caller_task(&caller) else {
            let _ = reply.send(Err(ApiError {
                code: ErrorCode::Internal,
                message: "this pane's task could not be resolved: try again".into(),
            }));
            return;
        };
        let caller_leaf = caller.clone();
        let Call::Browser {
            command,
            intent,
            timeout_ms,
        } = call
        else {
            let _ = reply.send(Err(ApiError {
                code: ErrorCode::BadRequest,
                message: "not a browser call".into(),
            }));
            return;
        };
        match command {
            BrowserCommand::Close => {
                let closed = self.close_browser(&task, cx);
                cx.background_spawn(async move {
                    let _ = closed.await;
                    let _ = reply.send(Ok(serde_json::json!({})));
                })
                .detach();
            }
            BrowserCommand::Help => {
                let _ = reply.send(Err(ApiError {
                    code: ErrorCode::BadRequest,
                    message: "'sh1ft browser help' is printed by the command".into(),
                }));
            }
            command => {
                // The first start of a task's browser shows its pane beside the caller; a
                // later `open` never brings back a pane the owner minimized.
                let first = matches!(command, BrowserCommand::Open { .. })
                    && !self.browsers.contains_key(&task)
                    && !self.browser_work.starting.contains_key(&task);
                let timeout = Duration::from_millis(timeout_ms.unwrap_or(BROWSER_TIMEOUT_MS));
                let gesture = Gesture {
                    agent: Some(caller),
                    words: words_of(&command),
                    intent,
                    at: Instant::now(),
                    result: GestureResult::Running,
                };
                self.drive_browser(task.clone(), gesture, command, timeout, reply, cx);
                if first {
                    self.show_browser_pane(&task, &caller_leaf, false, window, cx);
                }
            }
        }
    }

    /// Runs an agent's `command` on `task`'s browser, started if needed, off the UI thread,
    /// and keeps it in the browser's history as `gesture`. Only Page methods act on the page,
    /// so the command goes through the browser's one queue and honors the owner's control.
    fn drive_browser(
        &mut self,
        task: String,
        gesture: Gesture,
        command: BrowserCommand,
        timeout: Duration,
        reply: Reply,
        cx: &mut Context<Self>,
    ) {
        let start = self.browser_for(&task, cx);
        let files = self
            .browser_run()
            .and_then(|run| fleet::files_dir(&run, &task).ok());
        cx.spawn(async move |this, cx| {
            let browser = match start.await {
                Ok(browser) => browser,
                Err(error) => {
                    let _ = reply.send(Err(api_error_of(error)));
                    let _ = this.update(cx, |w, cx| w.browsers_changed(cx));
                    return;
                }
            };
            let entry = this
                .update(cx, |w, cx| w.begin_gesture(&task, &browser, gesture, cx))
                .ok()
                .flatten();
            let driven = browser.clone();
            let outcome = cx
                .background_spawn(
                    async move { run_command(&driven, command, timeout, files).await },
                )
                .await;
            let restarted = this
                .update(cx, |w, cx| {
                    w.end_gesture(&task, &browser, entry, &outcome, cx)
                })
                .unwrap_or(false);
            let answer = outcome.and_then(|(info, file)| {
                serde_json::to_value(browser_result(info, file, restarted)).map_err(|error| {
                    ApiError {
                        code: ErrorCode::Internal,
                        message: error.to_string(),
                    }
                })
            });
            let _ = reply.send(answer);
            // Once answered: the agent never waits on its thumbnail.
            let _ = this.update(cx, |w, cx| w.take_thumbnail(&task, &browser, cx));
        })
        .detach();
    }

    /// Appends `gesture` to the history of `task`'s browser, if `browser` is still the one it
    /// holds; its id in the history.
    fn begin_gesture(
        &mut self,
        task: &str,
        browser: &Arc<Browser>,
        gesture: Gesture,
        cx: &mut Context<Self>,
    ) -> Option<u64> {
        let slot = self.browser_slot(task, browser)?;
        let entry = slot.history.push(gesture);
        self.refresh_browser_overlay(task, cx);
        Some(entry)
    }

    /// Records how the gesture at `entry` ended, and whether the browser was restarted since
    /// the previous answer: said once, on the first command that succeeds after the restart.
    fn end_gesture(
        &mut self,
        task: &str,
        browser: &Arc<Browser>,
        entry: Option<u64>,
        outcome: &Result<(PageInfo, Option<PathBuf>), ApiError>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(slot) = self.browser_slot(task, browser) else {
            return false;
        };
        slot.last_used = Instant::now();
        if let Some(gesture) = entry.and_then(|entry| slot.history.get_mut(entry)) {
            gesture.result = match outcome {
                Ok(_) => GestureResult::Done,
                Err(error) => GestureResult::Failed(error.message.clone()),
            };
        }
        let restarted = outcome.is_ok() && std::mem::take(&mut slot.restarted);
        self.refresh_browser_overlay(task, cx);
        restarted
    }

    /// Captures the page of `task`'s browser off the UI thread, after an agent's gesture, for
    /// its sidebar row; a capture that fails leaves the previous thumbnail.
    fn take_thumbnail(&mut self, task: &str, browser: &Arc<Browser>, cx: &mut Context<Self>) {
        let Some(slot) = self.browser_slot(task, browser) else {
            return;
        };
        let asked = slot.thumbnail.ask();
        let (task, browser) = (task.to_owned(), browser.clone());
        let renderer = cx.svg_renderer();
        cx.spawn(async move |this, cx| {
            let captured = browser.clone();
            let image = cx
                .background_spawn(async move {
                    let jpeg = captured.page().thumbnail(THUMBNAIL_WIDTH).await.ok()?;
                    gpui::Image::from_bytes(gpui::ImageFormat::Jpeg, jpeg)
                        .to_image_data(renderer)
                        .ok()
                })
                .await;
            let Some(image) = image else {
                return;
            };
            let _ = this.update(cx, |w, cx| {
                w.adopt_thumbnail(&task, &browser, asked, image, cx)
            });
        })
        .detach();
    }

    /// Keeps `image` as the thumbnail of `task`'s browser if it is the latest asked for; the
    /// one it replaces leaves the atlas. A refused one was never drawn.
    fn adopt_thumbnail(
        &mut self,
        task: &str,
        browser: &Arc<Browser>,
        asked: u64,
        image: Arc<RenderImage>,
        cx: &mut Context<Self>,
    ) {
        let Some(slot) = self.browser_slot(task, browser) else {
            return;
        };
        let Ok(replaced) = slot.thumbnail.adopt(asked, image) else {
            return;
        };
        self.browser_work.thumbnails_taken += 1;
        if let Some(old) = replaced {
            self.drop_thumbnail(old, cx);
        }
        cx.notify();
    }

    /// Drops `slot`'s thumbnail from the atlas, as its slot goes.
    fn forget_thumbnail(&mut self, slot: &mut BrowserSlot, cx: &mut Context<Self>) {
        if let Some(image) = slot.thumbnail.image.take() {
            self.drop_thumbnail(image, cx);
        }
    }

    /// Drops `image` from every window's atlas once the current update is over: inside a
    /// window's update, that window is out of the app's list and would keep it.
    fn drop_thumbnail(&mut self, image: Arc<RenderImage>, cx: &mut Context<Self>) {
        self.browser_work.thumbnails_dropped += 1;
        cx.defer(move |cx| cx.drop_image(image, None));
    }

    /// Thumbnails kept and not dropped from the atlas yet: for the checks.
    pub fn thumbnails_held(&self) -> u64 {
        self.browser_work.thumbnails_taken - self.browser_work.thumbnails_dropped
    }

    /// Thumbnails kept so far, replaced or not: for the checks.
    pub fn thumbnails_taken(&self) -> u64 {
        self.browser_work.thumbnails_taken
    }

    /// The overlay of `task`'s pane, read again from its browser's history and control.
    fn refresh_browser_overlay(&mut self, task: &str, cx: &mut Context<Self>) {
        let Some((view, _)) = self.browser_views.get(task) else {
            return;
        };
        let overlay = match self.browsers.get_mut(task) {
            Some(slot) => {
                let workspace = &self.workspace;
                let seed = |agent: &str| {
                    workspace
                        .pane(agent)
                        .map_or(agent, sections::face_seed)
                        .to_owned()
                };
                Overlay::from(
                    slot.history.entries.make_contiguous(),
                    slot.browser.control(),
                    slot.browser.page().viewport(),
                    SCHEME,
                    &seed,
                )
            }
            None => Overlay::default(),
        };
        let caps = self.keymap.action_caps("toggle_control");
        view.update(cx, |view, cx| view.set_overlay(overlay, caps, cx));
    }

    /// The owner takes `task`'s page, or gives it back: while taken, agents' commands that act
    /// on it are refused with `owner_has_control`.
    pub(super) fn toggle_browser_control(&mut self, task: &str, cx: &mut Context<Self>) -> bool {
        let Some(slot) = self
            .browsers
            .get(task)
            .filter(|slot| !slot.stopping && !slot.browser.exited())
        else {
            return false;
        };
        let control = match slot.browser.control() {
            Control::Shared => Control::Owner,
            Control::Owner => Control::Shared,
        };
        slot.browser.set_control(control);
        self.refresh_browser_overlay(task, cx);
        true
    }

    /// What each task's sidebar row shows of its browser, by task key: only a browser an
    /// agent drives, once its thumbnail is taken.
    pub(super) fn browser_marks(&self) -> HashMap<String, BrowserMark<Arc<RenderImage>>> {
        self.browsers
            .iter()
            .filter_map(|(task, slot)| {
                let mark = browser_mark(
                    !slot.stopping && !slot.browser.exited(),
                    slot.thumbnail.image.clone(),
                    slot.history.entries.iter(),
                )?;
                Some((task.clone(), mark))
            })
            .collect()
    }

    /// Whether `task`'s sidebar row shows its browser's thumbnail: for the checks, as GPUI
    /// keeps a debug selector's bounds once drawn.
    pub fn thumbnail_shown(&self, task: &str) -> bool {
        self.browser_marks().contains_key(task)
    }

    /// The slot of `task` while it still holds `browser`.
    fn browser_slot(&mut self, task: &str, browser: &Arc<Browser>) -> Option<&mut BrowserSlot> {
        self.browsers
            .get_mut(task)
            .filter(|slot| Arc::ptr_eq(&slot.browser, browser))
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

    /// The pane of `task`'s browser, if its leaf is in a tab.
    pub fn browser_view(&self, task: &str) -> Option<&Entity<BrowserView>> {
        self.browser_views.get(task).map(|(view, _)| view)
    }

    /// Shows the browser pane of `task` right of `beside` (else of the task's focused pane),
    /// focused when `select`. One already there, in the tree or on the shelf, stays where it
    /// is unless `select`.
    pub fn show_browser_pane(
        &mut self,
        task: &str,
        beside: &str,
        select: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let before = self.before_change();
        if self.workspace.open_browser(task, beside, select).is_some() {
            self.after_change(before, window, cx);
        }
    }

    /// `+ Add` > Browser: the selected task's browser pane right of the focused pane, focused,
    /// its browser started if it has none.
    pub(super) fn add_browser_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.workspace.selected_tab() else {
            return;
        };
        let (task, beside) = (tab.key.clone(), tab.focused.clone());
        let start = self.browser_for(&task, cx);
        self.show_browser_pane(&task, &beside, true, window, cx);
        cx.spawn(async move |this, cx| {
            if start.await.is_err() {
                let _ = this.update(cx, |w, cx| w.browsers_changed(cx));
            }
        })
        .detach();
    }

    /// The address field of `task`'s browser pane opens, its pane focused.
    pub fn edit_browser_address(
        &mut self,
        task: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(view) = self.browser_view(task).cloned() else {
            return;
        };
        self.select_address(&browser_leaf(task), window, cx);
        view.update(cx, |view, cx| view.edit_address(cx));
        view.read(cx).focus_handle(cx).focus(window);
    }

    /// The owner's navigation from the pane's bar, ahead of waiting agents and whoever has
    /// control, kept in the browser's history as the owner's.
    pub fn navigate_browser(&mut self, task: &str, navigation: Navigation, cx: &mut Context<Self>) {
        let Some(browser) = self
            .browsers
            .get(task)
            .filter(|slot| !slot.stopping && !slot.browser.exited())
            .map(|slot| slot.browser.clone())
        else {
            return;
        };
        let gesture = Gesture {
            agent: None,
            words: owner_words(&navigation),
            intent: None,
            at: Instant::now(),
            result: GestureResult::Running,
        };
        let entry = self.begin_gesture(task, &browser, gesture, cx);
        let task = task.to_owned();
        cx.spawn(async move |this, cx| {
            let driven = browser.clone();
            let outcome = cx
                .background_spawn(async move {
                    driven
                        .page()
                        .navigate_as_owner(&navigation, Duration::from_millis(BROWSER_TIMEOUT_MS))
                        .await
                })
                .await
                .map(|info| (info, None))
                .map_err(api_error_of);
            let _ = this.update(cx, |w, cx| {
                w.end_gesture(&task, &browser, entry, &outcome, cx)
            });
        })
        .detach();
    }

    /// The task browsers changed (one started, stopped or ended): their panes follow once the
    /// current update is over, as after any change of layout.
    pub(super) fn browsers_changed(&mut self, cx: &mut Context<Self>) {
        let handle = self.handle;
        let this = cx.entity().downgrade();
        cx.defer(move |cx| {
            let _ = handle.update(cx, |_, window, cx| {
                let _ = this.update(cx, |w, cx| {
                    let before = w.before_change();
                    w.after_change(before, window, cx);
                });
            });
        });
    }

    /// The browser panes follow their browsers: a pane whose browser is gone (no slot, no start
    /// under way) leaves its task; each pane in a tab has its view, which streams from the
    /// browser while its Chromium runs.
    pub(super) fn sync_browser_panes(&mut self, cx: &mut Context<Self>) {
        self.browser_work.prune();
        let leaves: Vec<String> = self
            .workspace
            .tabs
            .iter()
            .flat_map(|t| t.leaves())
            .filter(|leaf| browser_target(leaf).is_some())
            .map(str::to_owned)
            .collect();
        let mut kept = HashSet::new();
        for leaf in leaves {
            let Some(task) = browser_target(&leaf) else {
                continue;
            };
            if self.browsers.contains_key(task) || self.browser_work.starting.contains_key(task) {
                kept.insert(task.to_owned());
            } else {
                self.workspace.close_leaf(&leaf);
            }
        }
        self.browser_views.retain(|task, _| kept.contains(task));
        for task in kept {
            if let hash_map::Entry::Vacant(slot) = self.browser_views.entry(task) {
                let view = cx.new(BrowserView::new);
                let key = slot.key().clone();
                let events = cx.subscribe(&view, move |w, _, event, cx| match event {
                    BrowserViewEvent::Navigate(navigation) => {
                        w.navigate_browser(&key, navigation.clone(), cx);
                    }
                    BrowserViewEvent::Changed => cx.notify(),
                    BrowserViewEvent::ToggleControl => {
                        w.toggle_browser_control(&key, cx);
                    }
                });
                slot.insert((view, events));
            }
        }
        // A new pane gets its overlay, and the others their key caps again: drawn only if changed.
        let tasks: Vec<String> = self.browser_views.keys().cloned().collect();
        for task in tasks {
            self.refresh_browser_overlay(&task, cx);
        }
        for (task, (view, _)) in &self.browser_views {
            let browser = self
                .browsers
                .get(task)
                .filter(|slot| !slot.stopping && !slot.browser.exited())
                .map(|slot| slot.browser.clone());
            // The address field closes once another pane has the focus.
            let focused = self.workspace.focused_leaf() == Some(browser_leaf(task).as_str());
            view.update(cx, |view, cx| {
                view.set_browser(browser, cx);
                if !focused {
                    view.close_address(cx);
                }
            });
        }
    }

    /// Only the panes of the selected task's tree stream, and of it only the filled one while
    /// one fills it. A window in the background still shows its panes.
    pub(super) fn update_browser_visibility(&mut self, cx: &mut Context<Self>) {
        let shown: HashSet<String> = self
            .workspace
            .selected_tab()
            .map(|tab| {
                let leaves = if tab.zoomed {
                    vec![tab.focused.as_str()]
                } else {
                    tab.visible()
                };
                leaves
                    .into_iter()
                    .filter_map(browser_target)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        for (task, (view, _)) in &self.browser_views {
            let visible = shown.contains(task);
            if view.read(cx).visible() != visible {
                view.update(cx, |view, cx| view.set_visible(visible, cx));
            }
        }
        self.browsers_shown = shown;
    }

    /// `cmd-w` on a browser pane: its browser ends, its page and profile gone, after a
    /// question.
    pub(super) fn close_browser_asking(
        &mut self,
        task: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let named = self.workspace.tabs.iter().find(|t| t.key == task);
        let title = named.map_or_else(String::new, |tab| task_title(&self.workspace, tab));
        let question = Some(browser_question(&title));
        self.close_asking(super::HeldClose::Browser(task), question, window, cx);
    }

    /// Ends `task`'s browser and takes its pane away, without asking.
    pub(super) fn close_browser_pane(
        &mut self,
        task: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Runs to its end on its own: nothing waits for it here.
        drop(self.close_browser(task, cx));
        let leaf = browser_leaf(task);
        self.select_with(window, cx, |ws| ws.close_leaf(&leaf));
    }
}

/// The thumbnail's width in pixels: drawn 34 points wide on a Retina sidebar.
const THUMBNAIL_WIDTH: u32 = 100;

/// The color scheme the viewport chip names: step 1 emulates none, so pages render light.
const SCHEME: &str = "clair";

/// The question before a task's browser ends: the task by its title, and what goes with it.
fn browser_question(task: &str) -> String {
    let task = sanitize(task);
    if task.is_empty() {
        "Close this task's browser? Its page, cookies and data are deleted.".into()
    } else {
        format!(
            "Close the browser of \u{201c}{task}\u{201d}? Its page, cookies and data are deleted."
        )
    }
}

/// What the owner's navigation does, in a few words, for the history: `goto <url>`.
fn owner_words(navigation: &Navigation) -> String {
    match navigation {
        Navigation::Goto(url) => format!("goto {url}"),
        Navigation::Reload => "reload".into(),
        Navigation::Back => "go-back".into(),
        Navigation::Forward => "go-forward".into(),
    }
}

/// The answer to an agent's command, as the page gave it: the handler cleans its text.
fn browser_result(info: PageInfo, file: Option<PathBuf>, restarted: bool) -> BrowserResult {
    BrowserResult {
        url: info.url,
        title: info.title,
        file,
        restarted,
        dismissed_dialogs: info.dismissed_dialogs,
        more_dialogs: info.more_dialogs,
    }
}

/// What an agent's command does, in a few words, for the history: `goto <url>`.
fn words_of(command: &BrowserCommand) -> String {
    match command {
        BrowserCommand::Open { url: Some(url) } => format!("open {url}"),
        BrowserCommand::Open { url: None } => "open".into(),
        BrowserCommand::Goto { url } => format!("goto {url}"),
        BrowserCommand::Reload => "reload".into(),
        BrowserCommand::GoBack => "go-back".into(),
        BrowserCommand::GoForward => "go-forward".into(),
        BrowserCommand::Screenshot {
            full_page: true, ..
        } => "screenshot --full-page".into(),
        BrowserCommand::Screenshot { .. } => "screenshot".into(),
        BrowserCommand::Resize { width, height } => format!("resize {width} {height}"),
        BrowserCommand::Close => "close".into(),
        BrowserCommand::Help => "help".into(),
    }
}

/// Runs `command` on the page, then reads where the page is; a screenshot is written to its
/// `filename`, else to a new file in `files` (the task's files folder).
async fn run_command(
    browser: &Browser,
    command: BrowserCommand,
    timeout: Duration,
    files: Option<PathBuf>,
) -> Result<(PageInfo, Option<PathBuf>), ApiError> {
    let page = browser.page();
    let mut file = None;
    let info = match command {
        BrowserCommand::Open { url: Some(url) } | BrowserCommand::Goto { url } => {
            page.goto(&url, timeout).await
        }
        BrowserCommand::Open { url: None } => page.info().await,
        BrowserCommand::Reload => page.reload(timeout).await,
        BrowserCommand::GoBack => page.go_back(timeout).await,
        BrowserCommand::GoForward => page.go_forward(timeout).await,
        BrowserCommand::Resize { width, height } => match page.resize(width, height).await {
            Ok(()) => page.info().await,
            Err(error) => Err(error),
        },
        BrowserCommand::Screenshot {
            full_page,
            filename,
        } => {
            // A file that cannot be written is refused before the capture.
            if let Some(path) = &filename {
                writable_parent(path)?;
            }
            let png = page.screenshot(full_page).await.map_err(api_error_of)?;
            file = Some(match filename {
                Some(path) => write_file(&path, &png)?,
                None => write_new_screenshot(files.as_deref(), full_page, &png)?,
            });
            page.info().await
        }
        // Answered before any browser is asked for.
        BrowserCommand::Close | BrowserCommand::Help => {
            Err(BrowserError::Refused("not a page command".into()))
        }
    };
    Ok((info.map_err(api_error_of)?, file))
}

/// Refuses `path` unless its parent folder exists: no folder is ever created for it.
fn writable_parent(path: &Path) -> Result<(), ApiError> {
    match path.parent() {
        Some(parent) if parent.is_dir() => Ok(()),
        _ => Err(ApiError {
            code: ErrorCode::BadRequest,
            message: format!(
                "{}: its folder does not exist, and sh1ft creates none",
                path.display()
            ),
        }),
    }
}

/// Writes `bytes` to `path`, replacing a file there; a symlink is refused, never followed.
fn write_file(path: &Path, bytes: &[u8]) -> Result<PathBuf, ApiError> {
    fleet::write_no_follow(path, bytes).map_err(|error| match error.kind() {
        std::io::ErrorKind::InvalidInput => ApiError {
            code: ErrorCode::BadRequest,
            message: format!("{}: {error}", path.display()),
        },
        _ => file_error(path, &error),
    })?;
    Ok(path.to_path_buf())
}

/// Writes `png` as `screenshot-<n>[-full].png` in `files`, `n` the first number no screenshot
/// of the task has: an existing file is never replaced.
fn write_new_screenshot(
    files: Option<&Path>,
    full_page: bool,
    png: &[u8],
) -> Result<PathBuf, ApiError> {
    let Some(files) = files else {
        return Err(ApiError {
            code: ErrorCode::Internal,
            message: "this window has no run folder".into(),
        });
    };
    fleet::prepare(files).map_err(api_error_of)?;
    let suffix = if full_page { "-full" } else { "" };
    let name = |n: u64, suffix: &str| files.join(format!("screenshot-{n}{suffix}.png"));
    let mut n = 1;
    loop {
        let taken = name(n, "").exists() || name(n, "-full").exists();
        if !taken {
            let path = name(n, suffix);
            match std::fs::File::options()
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(mut out) => {
                    out.write_all(png)
                        .map_err(|error| file_error(&path, &error))?;
                    return Ok(path);
                }
                // Taken meanwhile by another command of the task: the next number.
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(file_error(&path, &error)),
            }
        }
        n += 1;
    }
}

fn file_error(path: &Path, error: &std::io::Error) -> ApiError {
    ApiError {
        code: ErrorCode::Internal,
        message: format!("could not write {}: {error}", path.display()),
    }
}

/// A browser error as the API reports it, its message kept: the owner's control and a closed
/// browser have codes of their own, a refusal (a navigation replaced by a later one, no
/// previous page) is a bad request, anything else is internal.
fn api_error_of(error: BrowserError) -> ApiError {
    let code = match &error {
        BrowserError::OwnerHasControl => ErrorCode::OwnerHasControl,
        BrowserError::Closed => ErrorCode::BrowserClosed,
        BrowserError::Refused(_) => ErrorCode::BadRequest,
        // Their own codes come with the step 2 commands.
        BrowserError::Protocol { .. }
        | BrowserError::UnknownRequest { .. }
        | BrowserError::StaleRef { .. }
        | BrowserError::NoMatch { .. }
        | BrowserError::StrictMode { .. }
        | BrowserError::Eval(_)
        | BrowserError::NoBrowser
        | BrowserError::Navigated
        | BrowserError::Timeout(_)
        | BrowserError::Launch(_)
        | BrowserError::Navigation { .. } => ErrorCode::Internal,
    };
    ApiError {
        code,
        message: error.to_string(),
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
    /// A capture that answers after a newer one is refused: the newer one stays.
    #[test]
    fn a_late_capture_never_replaces_a_newer_one() {
        let mut thumbnail = super::Thumbnail::default();
        let (older, newer) = (thumbnail.ask(), thumbnail.ask());
        assert_eq!(thumbnail.adopt(newer, "newer"), Ok(None));
        assert_eq!(thumbnail.adopt(older, "older"), Err("older"));
        assert_eq!(thumbnail.image, Some("newer"));
    }

    /// A newer capture gives back the one it replaces, for the atlas to drop.
    #[test]
    fn a_new_thumbnail_hands_back_the_old_one() {
        let mut thumbnail = super::Thumbnail::default();
        let first = thumbnail.ask();
        assert_eq!(thumbnail.adopt(first, "first"), Ok(None));
        let second = thumbnail.ask();
        assert_eq!(thumbnail.adopt(second, "second"), Ok(Some("first")));
        assert_eq!(thumbnail.image, Some("second"));
    }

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

    /// A `--filename` that is a symlink is refused, its target left as it was: an agent
    /// cannot have a screenshot land on a file it points at.
    #[test]
    fn a_screenshot_never_follows_a_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("zshrc");
        std::fs::write(&target, "export PATH").unwrap();
        let shot = dir.path().join("shot.png");
        std::os::unix::fs::symlink(&target, &shot).unwrap();
        let error = write_file(&shot, b"png").unwrap_err();
        assert_eq!(error.code, ErrorCode::BadRequest, "{}", error.message);
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "export PATH");
        let plain = dir.path().join("plain.png");
        std::fs::write(&plain, "old").unwrap();
        assert_eq!(write_file(&plain, b"png").unwrap(), plain);
        assert_eq!(std::fs::read(&plain).unwrap(), b"png");
    }

    #[test]
    fn the_close_question_names_the_task_and_its_cookies() {
        let asked = browser_question("Hôtel Vaulnaire");
        assert!(asked.contains("\u{201c}Hôtel Vaulnaire\u{201d}"), "{asked}");
        assert!(asked.contains("cookies"), "{asked}");
        assert!(browser_question("").contains("this task's browser"));
    }

    fn gesture(words: &str) -> Gesture {
        Gesture {
            agent: Some("t1".into()),
            words: words.into(),
            intent: None,
            at: Instant::now(),
            result: GestureResult::Running,
        }
    }

    /// The history keeps the latest [`HISTORY_CAP`] gestures; a gesture still running when
    /// older ones go is still found by its id, and one dropped is not.
    #[test]
    fn history_keeps_the_latest_gestures() {
        let mut history = History::default();
        let first = history.push(gesture("goto /0"));
        let ids: Vec<u64> = (1..=HISTORY_CAP)
            .map(|n| history.push(gesture(&format!("goto /{n}"))))
            .collect();
        assert_eq!(history.entries.len(), HISTORY_CAP);
        assert!(history.get_mut(first).is_none(), "the oldest went");
        assert_eq!(history.entries[0].words, "goto /1");
        let last = *ids.last().unwrap();
        assert_eq!(
            history.get_mut(last).unwrap().words,
            format!("goto /{HISTORY_CAP}")
        );
        assert_eq!(history.get_mut(ids[0]).unwrap().words, "goto /1");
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
