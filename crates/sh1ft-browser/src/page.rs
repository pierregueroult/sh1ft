//! The task browser's page: navigation, history, viewport, screenshots, the screencast and the
//! owner's input.

use crate::browser::{Control, Shared, Subscribers};
use crate::dialogs::Dismissed;
use crate::frames::{FrameInfo, Frames};
use crate::inject::Instances;
use crate::input::OwnerInput;
use crate::queue::{Queue, QueueGuard};
use crate::record::TaskRecord;
use crate::scope::Scope;
use crate::screencast::{self, Frame, Relay};
use crate::target::{self, Element};
use crate::{BrowserError, Cdp, Event, base64, cert, element_shot, eval, snapshot};
use serde_json::{Value, json};
use smol::Timer;
use smol::channel::{Receiver, Sender};
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// A refused connection is retried this long at least (a dev server still starting).
const RETRY_REFUSED: Duration = Duration::from_secs(30);
const RETRY_EVERY: Duration = Duration::from_millis(250);
/// For the calls that take no timeout of their own.
const CALL_TIMEOUT: Duration = Duration::from_secs(10);
/// Chromium draws a thumbnail in tens of milliseconds.
const THUMBNAIL_TIMEOUT: Duration = Duration::from_secs(2);
/// What follows a capture (the viewport sent again, the screencast's restart), the waits for
/// their turns included: it runs after the capture's own deadline.
const RENEW_TIMEOUT: Duration = Duration::from_secs(2);
/// While another navigation commits, Chromium may answer a history read with "Not attached to
/// an active page": the read is tried this many times, this far apart.
const DETACHED_TRIES: usize = 5;
const DETACHED_PAUSE: Duration = Duration::from_millis(50);

/// The page's size in CSS pixels and its device scale.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Viewport {
    pub width: u32,
    pub height: u32,
    pub scale: f64,
}

impl Viewport {
    pub const DEFAULT: Viewport = Viewport {
        width: 1280,
        height: 800,
        scale: 2.0,
    };
}

/// Where the page is, and the dialogs dismissed since the previous answer: at most 16
/// messages, each cut to 1 KiB, and the count of the others in `more_dialogs`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageInfo {
    pub url: String,
    pub title: String,
    pub dismissed_dialogs: Vec<String>,
    pub more_dialogs: usize,
}

/// A navigation the owner asks for from the pane's bar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Navigation {
    Goto(String),
    Reload,
    Back,
    Forward,
}

/// Who sends a navigation: an agent waits behind the owner and is refused while the owner has
/// control; the owner goes first and always may.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Actor {
    Agent,
    Owner,
}

/// The text the owner has selected: in a text field, its selected part; else the document's
/// selection.
const SELECTION: &str = "(() => { const e = document.activeElement; \
    if (e && typeof e.selectionStart === 'number' && typeof e.value === 'string') \
    { return e.value.slice(e.selectionStart, e.selectionEnd); } \
    return String(window.getSelection() ?? ''); })()";

pub struct Page {
    cdp: Arc<Cdp>,
    session: String,
    target: String,
    subscribers: Subscribers,
    dismissed: Arc<Mutex<Dismissed>>,
    /// The frames' contexts, kept by the pump.
    frames: Arc<Mutex<Frames>>,
    /// The injected script's instances and the frames' numbers; never locked by the pump.
    instances: Mutex<Instances>,
    /// The task's logs and counters, which outlive this page.
    record: Arc<TaskRecord>,
    viewport: Mutex<Viewport>,
    /// Never receives: it closes when the browser does.
    closed: Receiver<()>,
    queue: Queue,
    control: Mutex<Control>,
    /// The latest agent navigation sent; sending a later one closes its channel, which ends
    /// the earlier one's wait at once.
    latest: Mutex<Option<Latest>>,
    /// The relay of the running screencast; dropping it ends the consumer's frames.
    screencast: Mutex<Option<Relay>>,
    /// Held while the screencast starts, stops or starts again, so they never interleave.
    screencast_turn: smol::lock::Mutex<()>,
    /// Held while the viewport is sent, so a resize and a restore never interleave.
    viewport_turn: smol::lock::Mutex<()>,
    /// Held through a capture and what follows it, and through a resize, so no capture,
    /// override or restore lands inside another capture. Taken first: then the agent slot (only
    /// to send), then `viewport_turn` or `screencast_turn`.
    capture_turn: smol::lock::Mutex<()>,
    /// Set while a capture drawn at another size or scale has not been followed by
    /// `after_capture` (it was cut short): the next capture or `settle` runs it.
    unsettled: AtomicBool,
}

impl Page {
    pub(crate) fn new(
        cdp: Arc<Cdp>,
        session: String,
        target: String,
        shared: Shared,
        record: Arc<TaskRecord>,
        viewport: Viewport,
        closed: Receiver<()>,
    ) -> Page {
        let Shared {
            subscribers,
            dismissed,
            frames,
        } = shared;
        record.reset_owner_control();
        Page {
            cdp,
            session,
            target,
            subscribers,
            dismissed,
            frames,
            instances: Mutex::default(),
            record,
            viewport: Mutex::new(viewport),
            closed,
            queue: Queue::default(),
            control: Mutex::new(Control::Shared),
            latest: Mutex::new(None),
            screencast: Mutex::new(None),
            screencast_turn: smol::lock::Mutex::new(()),
            viewport_turn: smol::lock::Mutex::new(()),
            capture_turn: smol::lock::Mutex::new(()),
            unsettled: AtomicBool::new(false),
        }
    }

    pub(crate) fn queue(&self) -> &Queue {
        &self.queue
    }

    pub(crate) fn control(&self) -> Control {
        *lock(&self.control)
    }

    pub(crate) fn set_control(&self, control: Control) {
        let mut current = lock(&self.control);
        self.record.set_owner_control(control == Control::Owner);
        *current = control;
    }

    /// The task's record: its console, requests, bug counts and counters.
    pub fn record(&self) -> &TaskRecord {
        &self.record
    }

    /// The flat CDP session of the page.
    pub fn session(&self) -> &str {
        &self.session
    }

    /// The id of the page's main frame, its target's.
    pub fn main_frame_id(&self) -> &str {
        &self.target
    }

    /// A frame of the page and its contexts, as the pump last saw them.
    pub fn frame(&self, frame_id: &str) -> Option<FrameInfo> {
        lock(&self.frames).by_frame(frame_id).cloned()
    }

    pub fn main_frame(&self) -> Option<FrameInfo> {
        lock(&self.frames).main().cloned()
    }

    pub(crate) fn instances(&self) -> MutexGuard<'_, Instances> {
        lock(&self.instances)
    }

    pub(crate) fn cdp(&self) -> &Cdp {
        &self.cdp
    }

    /// A new object group for the remote objects of one command, released when it drops.
    pub fn scope(&self) -> Scope {
        Scope::new(self.cdp.clone())
    }

    /// A CDP call of a command that reads the page, sent in the queue's agent slot held only
    /// while it is sent: the owner's input keeps its place, the reply is awaited outside the
    /// slot. The owner's control is not checked: reading the page is always allowed.
    ///
    /// The slot is not reentrant: no caller holds it around a call that comes here (an
    /// injection, `inject::instance`, sends its script through this), or it would wait on
    /// itself until the command's deadline. `an_agent_waiting_for_a_snapshot_holds_no_slot`
    /// (`tests/queue.rs`) checks the owner's slot stays free during a slow snapshot.
    pub(crate) async fn queued(
        &self,
        session: Option<&str>,
        method: &str,
        params: Value,
    ) -> Result<Value, BrowserError> {
        let sent = {
            // Never held while Chromium answers (spec, the queue): the slot ends before the await.
            let _slot = self.queue.agent().await?;
            self.cdp.call(session, method, params)
        };
        sent.await
    }

    /// The events of every session of the page from now on, once the pump has applied them to
    /// the frames; closed with the browser.
    pub(crate) fn subscribe(&self) -> Receiver<Event> {
        self.subscribers.subscribe()
    }

    /// Navigates, retrying a refused connection every 250 ms for 30 s (or `timeout` if longer),
    /// then waits for `load` within `timeout`.
    /// A later agent navigation, sent meanwhile, ends this one at once with
    /// `Refused("another navigation replaced this one: <its URL>")`.
    pub async fn goto(&self, url: &str, timeout: Duration) -> Result<PageInfo, BrowserError> {
        self.guarded(self.navigate(url, timeout, Actor::Agent))
            .await
    }

    pub async fn reload(&self, timeout: Duration) -> Result<PageInfo, BrowserError> {
        self.guarded(self.reload_as(timeout, Actor::Agent)).await
    }

    /// Fails with `Refused("no previous page")` at the start of the history.
    pub async fn go_back(&self, timeout: Duration) -> Result<PageInfo, BrowserError> {
        self.guarded(self.step(-1, timeout, Actor::Agent)).await
    }

    /// Fails with `Refused("no next page")` at the end of the history.
    pub async fn go_forward(&self, timeout: Duration) -> Result<PageInfo, BrowserError> {
        self.guarded(self.step(1, timeout, Actor::Agent)).await
    }

    /// The owner's navigation, ahead of waiting agents and whoever has control; it replaces an
    /// agent navigation under way as a later agent one would.
    pub async fn navigate_as_owner(
        &self,
        navigation: &Navigation,
        timeout: Duration,
    ) -> Result<PageInfo, BrowserError> {
        let owner = Actor::Owner;
        match navigation {
            Navigation::Goto(url) => self.guarded(self.navigate(url, timeout, owner)).await,
            Navigation::Reload => self.guarded(self.reload_as(timeout, owner)).await,
            Navigation::Back => self.guarded(self.step(-1, timeout, owner)).await,
            Navigation::Forward => self.guarded(self.step(1, timeout, owner)).await,
        }
    }

    /// Playwright's aria snapshot in its `ai` mode as YAML, iframes merged, within `timeout`:
    /// of the page, waited for while the document has no root yet, or of `target`'s element
    /// (`Page::resolve`). `depth` limits the levels shown.
    pub async fn snapshot(
        &self,
        target: Option<&str>,
        depth: Option<u32>,
        timeout: Duration,
    ) -> Result<String, BrowserError> {
        let deadline = Instant::now() + timeout;
        let take = snapshot::take(self, target, depth, deadline);
        self.guarded(before(deadline, take, || "the snapshot".to_owned()))
            .await
    }

    /// The element `target` names (a reference, a locator or a CSS selector of the main frame),
    /// a selector being looked for until `timeout` while it matches nothing.
    pub async fn resolve(&self, target: &str, timeout: Duration) -> Result<Element, BrowserError> {
        let deadline = Instant::now() + timeout;
        let element = target::element(self, target, deadline);
        self.guarded(before(deadline, element, || target.to_owned()))
            .await
    }

    /// The value of `js`, an expression or a function, in the page's main world, as text; a
    /// function is called with `target`'s element. Refused while the owner has control.
    pub async fn eval(
        &self,
        js: &str,
        target: Option<&str>,
        timeout: Duration,
    ) -> Result<String, BrowserError> {
        let deadline = Instant::now() + timeout;
        self.guarded(eval::run(self, js, target, deadline)).await
    }

    /// A PNG of `target`'s element once it is visible and stable, and the element's label
    /// (`e5`, or `element` for a selector).
    pub async fn element_screenshot(
        &self,
        target: &str,
        timeout: Duration,
    ) -> Result<(Vec<u8>, String), BrowserError> {
        let deadline = Instant::now() + timeout;
        let shot = element_shot::capture(self, target, deadline);
        let shot = self
            .guarded(before(deadline, shot, || target.to_owned()))
            .await;
        self.settle().await;
        shot
    }

    /// The text selected in the page, for the owner's copy: Chromium's own clipboard is not
    /// the system's.
    pub async fn selection(&self) -> Result<String, BrowserError> {
        let read = async {
            let _slot = self.queue.owner().await?;
            self.call(
                "Runtime.evaluate",
                json!({"expression": SELECTION, "returnByValue": true}),
            )
            .await
        };
        let reply = self
            .guarded(self.within_call_timeout("the selection", read))
            .await?;
        Ok(reply["result"]["value"]
            .as_str()
            .unwrap_or_default()
            .to_owned())
    }

    async fn reload_as(&self, timeout: Duration, actor: Actor) -> Result<PageInfo, BrowserError> {
        self.move_in_history("the reload", timeout, actor, || {
            self.call("Page.reload", json!({}))
        })
        .await
    }

    /// New size in CSS pixels; the scale stays.
    pub async fn resize(&self, width: u32, height: u32) -> Result<(), BrowserError> {
        let scale = self.lock_viewport().scale;
        let viewport = Viewport {
            width,
            height,
            scale,
        };
        let deadline = Instant::now() + CALL_TIMEOUT;
        let resize = async {
            // Its override never lands inside a capture.
            let _turn = self.capture_turn(deadline, "the resize").await?;
            let slot = self.agent_slot().await?;
            let _viewport = self.viewport_turn.lock().await;
            let sent = self.viewport_call(viewport);
            // The slot is held only while the override is sent, never while Chromium applies it.
            drop(slot);
            sent.await?;
            *self.lock_viewport() = viewport;
            Ok(())
        };
        self.guarded(before(deadline, resize, || "the resize".to_owned()))
            .await
    }

    /// Streams frames of at most `max_width` x `max_height` device pixels (the pane's size), a
    /// slot of one: read each frame, then `ack` it once painted. A running screencast is
    /// replaced. The receiver closes when the screencast stops or the browser closes.
    pub async fn start_screencast(
        &self,
        max_width: u32,
        max_height: u32,
    ) -> Result<Receiver<Frame>, BrowserError> {
        let _turn = self.screencast_turn.lock().await;
        // Chromium refuses a start while a screencast runs ("Screencast is already active"),
        // and only a stop forgets the frames the old one left in flight.
        self.end_relay();
        self.send_stop().await;
        let (relay, frames) = screencast::relay(
            self.cdp.clone(),
            self.session.clone(),
            self.cdp.frames(),
            (max_width, max_height),
        );
        *lock(&self.screencast) = Some(relay);
        let start = self.call(
            "Page.startScreencast",
            screencast::start_params(max_width, max_height),
        );
        let started = self
            .guarded(self.within_call_timeout("the screencast", start))
            .await;
        if let Err(error) = started {
            self.end_relay();
            return Err(error);
        }
        Ok(frames)
    }

    /// Lets Chromium send the next frame.
    pub fn ack(&self, frame: i64) {
        screencast::ack(&self.cdp, &self.session, frame);
    }

    /// Stops the screencast: its receiver closes, and no frame of it is left for the next one.
    pub async fn stop_screencast(&self) {
        let _turn = self.screencast_turn.lock().await;
        self.end_relay();
        self.send_stop().await;
    }

    /// After a capture that renders the page at another size or scale (a thumbnail's clip, an
    /// element, a page taller than the viewport), within `RENEW_TIMEOUT`: the page's viewport
    /// is sent again, then the screencast starts again.
    async fn after_capture(&self) {
        let deadline = Instant::now() + RENEW_TIMEOUT;
        let restore = before(deadline, self.restore_viewport(), || {
            "the viewport's restore".to_owned()
        });
        // A restore that fails or does not answer in time is not tried again here (the capture
        // still counts as settled): the next scaled capture's own restore or a resize sends the
        // viewport again.
        let _ = self.guarded(restore).await;
        self.renew_screencast(deadline).await;
        // Already let through before the restart, unless the restart was skipped or failed.
        self.hold_frames(false);
    }

    /// Holds the running screencast's frames back from the pane, or lets them through again.
    fn hold_frames(&self, held: bool) {
        if let Some(relay) = lock(&self.screencast).as_ref() {
            relay.hold(held);
        }
    }

    /// `Page.captureScreenshot` with `params` in the capture turn, answered by `deadline` (then
    /// `Timeout(what())`), `after_capture` following it when `scaled` (a clip, or the page beyond
    /// the viewport). The agent slot is held only while the capture is sent, behind the owner's
    /// input; never while Chromium draws it. A navigation that commits during a scaled capture
    /// makes Chromium drop it unanswered and lose the page's device metrics (see
    /// `restore_viewport`): it ends the wait at once with an error.
    async fn capture(
        &self,
        params: Value,
        scaled: bool,
        deadline: Instant,
        what: &str,
    ) -> Result<Value, BrowserError> {
        let _turn = self.capture_turn(deadline, what).await?;
        self.capture_in_turn(params, scaled, deadline, what).await
    }

    /// The capture turn, had by `deadline` (then `Timeout(what)`), with what a capture cut short
    /// left undone run first.
    pub(crate) async fn capture_turn(
        &self,
        deadline: Instant,
        what: &str,
    ) -> Result<smol::lock::MutexGuard<'_, ()>, BrowserError> {
        let turn = async { Ok(self.capture_turn.lock().await) };
        let turn = self
            .guarded(before(deadline, turn, || what.to_owned()))
            .await?;
        self.settle_in_turn().await;
        Ok(turn)
    }

    /// `capture`, the capture turn already held.
    pub(crate) async fn capture_in_turn(
        &self,
        params: Value,
        scaled: bool,
        deadline: Instant,
        what: &str,
    ) -> Result<Value, BrowserError> {
        // Set before the send: a capture cut short meanwhile leaves it for the next one.
        self.unsettled.store(scaled, Ordering::Release);
        if scaled {
            // Chromium streams the capture's own render as a frame: the pane keeps its last one
            // until the screencast starts again (`renew_screencast`).
            self.hold_frames(true);
        }
        let (shot, events) = {
            let _slot = self.queue.agent().await?;
            let events = self.subscribers.subscribe();
            (self.call("Page.captureScreenshot", params), events)
        };
        let navigated = async {
            if scaled {
                self.main_frame_navigated(&events).await
            } else {
                smol::future::pending().await
            }
        };
        let shot = before(deadline, smol::future::or(shot, navigated), || {
            what.to_owned()
        });
        let reply = self.guarded(shot).await;
        self.settle_in_turn().await;
        reply
    }

    /// `after_capture` if a scaled capture left it undone, the capture turn held. The flag is
    /// cleared only once it has run: dropped halfway (a command's deadline between the
    /// screencast's stop and start), it runs again at the next turn.
    async fn settle_in_turn(&self) {
        if self.unsettled.load(Ordering::Acquire) {
            self.after_capture().await;
            self.unsettled.store(false, Ordering::Release);
        }
    }

    /// `after_capture`, in the capture turn, if a capture cut short left it undone; skipped if
    /// the turn is not had within `RENEW_TIMEOUT`, the next capture running it then.
    async fn settle(&self) {
        let turn = async { Ok(self.capture_turn.lock().await) };
        let deadline = Instant::now() + RENEW_TIMEOUT;
        let Ok(_turn) = before(deadline, turn, String::new).await else {
            return;
        };
        self.settle_in_turn().await;
    }

    /// Ends with an error when the main frame commits a new document: a capture it cuts short
    /// is never answered.
    async fn main_frame_navigated<T>(&self, events: &Receiver<Event>) -> Result<T, BrowserError> {
        while let Ok(event) = events.recv().await {
            if event.method == "Page.frameNavigated" && event.params["frame"]["id"] == self.target {
                return Err(BrowserError::Protocol {
                    code: 0,
                    message: "the page navigated during the capture".into(),
                });
            }
        }
        Err(BrowserError::Closed)
    }

    /// Chromium renders a capture's clip and scale through a device metrics override of its
    /// own, then puts the page's back; a navigation that commits meanwhile loses that, and every
    /// later render (the screencast, a plain screenshot) draws the page at the capture's scale
    /// in a corner while the page still measures its own size (measured, Chromium 159). Sending
    /// the page's override again repairs it, and changes nothing otherwise (no `resize` event).
    async fn restore_viewport(&self) -> Result<(), BrowserError> {
        let _turn = self.viewport_turn.lock().await;
        let viewport = *self.lock_viewport();
        self.send_viewport(viewport).await
    }

    /// Chromium streams a capture's render as a frame, and may draw none after it, so the pane
    /// would keep it. A running screencast starts again at its size, the same consumer reading
    /// on: the first frame of a start is always sent. A stop or a start that fails or does not
    /// answer by `deadline` ends the consumer's frames, so the pane starts a stream of its own
    /// instead of freezing.
    async fn renew_screencast(&self, deadline: Instant) {
        let turn = async { Ok(self.screencast_turn.lock().await) };
        // A start or stop running meanwhile sends a fresh first frame itself.
        let Ok(_turn) = before(deadline, turn, String::new).await else {
            return;
        };
        let Some((width, height)) = lock(&self.screencast).as_ref().and_then(Relay::read_at) else {
            return;
        };
        let restart = async {
            self.call("Page.stopScreencast", json!({})).await?;
            self.cdp.clear_frames();
            // The capture's frames are gone: the start's first frame is the page's.
            self.hold_frames(false);
            let start = screencast::start_params(width, height);
            self.call("Page.startScreencast", start).await
        };
        let restarted = before(deadline, restart, || "the screencast's restart".to_owned());
        if self.guarded(restarted).await.is_err() {
            self.end_relay();
        }
    }

    /// `Page.stopScreencast`, then the frames it left in the reader's slot acknowledged and
    /// dropped.
    async fn send_stop(&self) {
        let stop = self.call("Page.stopScreencast", json!({}));
        // A browser that has closed or does not answer has stopped streaming to us anyway.
        let _ = self
            .guarded(self.within_call_timeout("the screencast to stop", stop))
            .await;
        // Frames sent before the reply are routed before it: the slot holds the last of them.
        self.cdp.clear_frames();
    }

    /// The owner's input, ahead of waiting agents; it works whoever has control.
    pub async fn input(&self, input: OwnerInput) -> Result<(), BrowserError> {
        let send = async {
            let _slot = self.queue.owner().await?;
            let (method, params) = input.command();
            self.call(method, params).await.map(drop)
        };
        self.guarded(self.within_call_timeout("the owner's input", send))
            .await
    }

    /// A PNG of the viewport, or of the whole page, at the device scale.
    pub async fn screenshot(&self, full_page: bool) -> Result<Vec<u8>, BrowserError> {
        let params = json!({"format": "png", "captureBeyondViewport": full_page});
        let deadline = Instant::now() + CALL_TIMEOUT;
        let reply = self
            .capture(params, full_page, deadline, "the screenshot")
            .await?;
        reply["data"]
            .as_str()
            .and_then(base64::decode)
            .ok_or_else(|| BrowserError::Protocol {
                code: 0,
                message: "the screenshot is not base64".into(),
            })
    }

    /// A small JPEG of what the viewport shows, `width` pixels wide, for the sidebar, through
    /// `capture`. The viewport is measured in the capture turn: another capture's override
    /// would change it.
    pub async fn thumbnail(&self, width: u32) -> Result<Vec<u8>, BrowserError> {
        const WHAT: &str = "the thumbnail";
        let deadline = Instant::now() + THUMBNAIL_TIMEOUT;
        let _turn = self.capture_turn(deadline, WHAT).await?;
        let capture = async {
            let metrics = self.call("Page.getLayoutMetrics", json!({}));
            let metrics = self
                .guarded(before(deadline, metrics, || WHAT.to_owned()))
                .await?;
            let shown = &metrics["cssVisualViewport"];
            let number = |key: &str| shown[key].as_f64().unwrap_or_default();
            let (shown_width, shown_height) = (number("clientWidth"), number("clientHeight"));
            if shown_width <= 0. || shown_height <= 0. {
                return Err(BrowserError::Protocol {
                    code: 0,
                    message: "the page shows nothing to capture".into(),
                });
            }
            let scale = f64::from(width) / (shown_width * self.viewport().scale);
            // The clip is in the document's coordinates: the viewport starts where it scrolled.
            let clip = json!({
                "x": number("pageX"),
                "y": number("pageY"),
                "width": shown_width,
                "height": shown_height,
                "scale": scale,
            });
            let params = json!({"format": "jpeg", "quality": 75, "clip": clip});
            self.capture_in_turn(params, true, deadline, WHAT).await
        };
        let reply = capture.await?;
        reply["data"]
            .as_str()
            .and_then(base64::decode)
            .ok_or_else(|| BrowserError::Protocol {
                code: 0,
                message: "the thumbnail is not base64".into(),
            })
    }

    /// The page's size and device scale, as last applied.
    pub fn viewport(&self) -> Viewport {
        *self.lock_viewport()
    }

    pub async fn info(&self) -> Result<PageInfo, BrowserError> {
        let current = self.current(None, Actor::Agent);
        self.guarded(self.within_call_timeout("the page's address", current))
            .await
    }

    /// The page's address and title for the owner's pane, read from its target alone (never
    /// its whole history): the dismissed dialogs stay for the agent's next answer.
    pub async fn location(&self) -> Result<PageInfo, BrowserError> {
        let read = self.cdp.call(
            None,
            "Target.getTargetInfo",
            json!({"targetId": self.target}),
        );
        let reply = self
            .guarded(self.within_call_timeout("the page's address", read))
            .await?;
        let field = |key: &str| {
            reply["targetInfo"][key]
                .as_str()
                .unwrap_or_default()
                .to_owned()
        };
        let (url, title) = (field("url"), field("title"));
        // A page without a title of its own is named by its address.
        let title = if title == url { String::new() } else { title };
        Ok(PageInfo {
            url,
            title,
            dismissed_dialogs: Vec::new(),
            more_dialogs: 0,
        })
    }

    pub(crate) async fn apply_viewport(&self, viewport: Viewport) -> Result<(), BrowserError> {
        let _turn = self.viewport_turn.lock().await;
        self.send_viewport(viewport).await?;
        *self.lock_viewport() = viewport;
        Ok(())
    }

    async fn send_viewport(&self, viewport: Viewport) -> Result<(), BrowserError> {
        self.viewport_call(viewport).await.map(drop)
    }

    /// `Emulation.setDeviceMetricsOverride` for `viewport`, queued for the writer when called.
    fn viewport_call(
        &self,
        viewport: Viewport,
    ) -> impl Future<Output = Result<Value, BrowserError>> + Send + use<> {
        self.call(
            "Emulation.setDeviceMetricsOverride",
            json!({
                "width": viewport.width,
                "height": viewport.height,
                "deviceScaleFactor": viewport.scale,
                "mobile": false,
            }),
        )
    }

    fn lock_viewport(&self) -> MutexGuard<'_, Viewport> {
        lock(&self.viewport)
    }

    /// Ends the screencast's relay, if any: its consumer's receiver closes.
    pub(crate) fn end_relay(&self) {
        lock(&self.screencast).take();
    }

    /// The queue's slot for an agent command that acts on the page, unless the owner has
    /// control, before or while it waited.
    pub(crate) async fn agent_slot(&self) -> Result<QueueGuard, BrowserError> {
        self.agents_may_act()?;
        let slot = self.queue.agent().await?;
        self.agents_may_act()?;
        Ok(slot)
    }

    pub(crate) fn agents_may_act(&self) -> Result<(), BrowserError> {
        match self.control() {
            Control::Shared => Ok(()),
            Control::Owner => Err(BrowserError::OwnerHasControl),
        }
    }

    /// Sends a navigation to `target` (its URL, or what it does) built by `send`. The agent
    /// slot is held only while the command is queued for the writer, which keeps the order of
    /// the commands: `send` must queue it when called, as `Page::call` does. The answer comes
    /// only once the response commits (seconds for a slow dev server) and is awaited outside
    /// the slot. Refused when `previous`, the attempt this one retries, was replaced: checked
    /// in the slot, so a retry never re-navigates over a later navigation. Returns the answer
    /// and a channel that closes when a later agent navigation is sent.
    async fn send_navigation<F>(
        &self,
        target: &str,
        previous: Option<&Receiver<()>>,
        actor: Actor,
        send: impl FnOnce() -> F,
    ) -> Result<(Value, Receiver<()>), BrowserError>
    where
        F: Future<Output = Result<Value, BrowserError>>,
    {
        let (answer, replaced) = {
            let _slot = match actor {
                Actor::Agent => self.agent_slot().await?,
                Actor::Owner => self.queue.owner().await?,
            };
            if previous.is_some_and(Receiver::is_closed) {
                return Err(self.replaced_error());
            }
            let (sent, replaced) = smol::channel::bounded(1);
            let latest = Latest {
                target: target.to_owned(),
                sent,
            };
            if let Some(previous) = lock(&self.latest).replace(latest) {
                previous.sent.close();
            }
            (send(), replaced)
        };
        let answer = smol::future::or(self.until_replaced(&replaced), answer).await?;
        Ok((answer, replaced))
    }

    /// Ends, with the later navigation's target, once `replaced` closes.
    async fn until_replaced<T>(&self, replaced: &Receiver<()>) -> Result<T, BrowserError> {
        // Nothing is ever sent: this ends when the channel closes.
        let _ = replaced.recv().await;
        Err(self.replaced_error())
    }

    fn replaced_error(&self) -> BrowserError {
        let target = lock(&self.latest)
            .as_ref()
            .map(|latest| latest.target.clone())
            .unwrap_or_default();
        BrowserError::Refused(format!("another navigation replaced this one: {target}"))
    }

    async fn history(&self) -> Result<Value, BrowserError> {
        retry_detached(|| self.call("Page.getNavigationHistory", json!({}))).await
    }

    fn call(
        &self,
        method: &str,
        params: Value,
    ) -> impl Future<Output = Result<Value, BrowserError>> + Send + use<> {
        self.cdp.call(Some(&self.session), method, params)
    }

    /// Answers `Closed` at once when the browser closes, before or during `work`.
    async fn guarded<T>(
        &self,
        work: impl Future<Output = Result<T, BrowserError>>,
    ) -> Result<T, BrowserError> {
        let closed = async {
            // Nothing is ever sent: this ends when the channel closes.
            let _ = self.closed.recv().await;
            Err(BrowserError::Closed)
        };
        smol::future::or(closed, work).await
    }

    async fn within_call_timeout<T>(
        &self,
        what: &str,
        work: impl Future<Output = Result<T, BrowserError>>,
    ) -> Result<T, BrowserError> {
        before(Instant::now() + CALL_TIMEOUT, work, || what.to_owned()).await
    }

    /// The whole navigation ends by one deadline, its budget (`timeout` plus `RETRY_REFUSED`,
    /// what the window gives a `goto`): each attempt and the wait for `load` get `timeout` at
    /// most, and never past it.
    async fn navigate(
        &self,
        url: &str,
        timeout: Duration,
        actor: Actor,
    ) -> Result<PageInfo, BrowserError> {
        let started = Instant::now();
        let budget = timeout + RETRY_REFUSED;
        let deadline = started + budget;
        let step_end = || (Instant::now() + timeout).min(deadline);
        let retry_for = timeout.max(RETRY_REFUSED);
        let retry_until = started + retry_for;
        let mut previous = None;
        let (events, loader, replaced) = loop {
            // A fresh subscription per attempt: the error pages of refused attempts stay out.
            let events = self.subscribers.subscribe();
            let (reply, replaced) = before(
                step_end(),
                self.send_navigation(url, previous.as_ref(), actor, || {
                    self.call("Page.navigate", json!({"url": url}))
                }),
                || format!("{url}: no answer within {timeout:?}"),
            )
            .await?;
            match reply["errorText"].as_str().unwrap_or_default() {
                "" => {
                    break (
                        events,
                        reply["loaderId"].as_str().map(str::to_owned),
                        replaced,
                    );
                }
                "net::ERR_CONNECTION_REFUSED" if Instant::now() + RETRY_EVERY < retry_until => {
                    // Retrying after a later navigation would undo it.
                    let pause = async {
                        Timer::after(RETRY_EVERY).await;
                        Ok(())
                    };
                    smol::future::or(self.until_replaced(&replaced), pause).await?;
                    previous = Some(replaced);
                }
                "net::ERR_CONNECTION_REFUSED" => {
                    return Err(BrowserError::Timeout(format!(
                        "{url}: the connection was refused for {retry_for:?}"
                    )));
                }
                reason => {
                    let reason = self
                        .refused_certificate(&events)
                        .unwrap_or_else(|| reason.to_owned());
                    return Err(BrowserError::Navigation {
                        url: url.to_owned(),
                        reason,
                    });
                }
            }
        };
        let settle = async {
            // No loader: a navigation inside the document, which fires no `load`.
            if let Some(loader) = loader {
                self.wait_load(&events, &loader, step_end(), || {
                    format!("{url}: load did not fire within {timeout:?}")
                })
                .await?;
            }
            let current = self.current(Some(&replaced), actor);
            before(deadline, current, || {
                format!("{url}: no answer within {budget:?}")
            })
            .await
        };
        // Polled first: once replaced, this navigation never answers with the later one's page.
        smol::future::or(self.until_replaced(&replaced), settle).await
    }

    /// A refused certificate shows only as `net::ERR_ABORTED` in the navigation's answer: the
    /// pump's answer to its event, published before it, says why.
    fn refused_certificate(&self, events: &Receiver<Event>) -> Option<String> {
        std::iter::from_fn(|| events.try_recv().ok()).find_map(|event| {
            let ours = event.session.as_deref() == Some(self.session.as_str());
            let request = event.params["requestURL"].as_str()?;
            (ours && event.method == "Security.certificateError" && !cert::accepted_host(request))
                .then(|| {
                    let error = event.params["errorType"]
                        .as_str()
                        .unwrap_or("certificate error");
                    format!(
                        "{error} for {request}, refused: an untrusted certificate is accepted only \
                         on localhost, 127.0.0.1 and ::1"
                    )
                })
        })
    }

    async fn step(
        &self,
        by: i64,
        timeout: Duration,
        actor: Actor,
    ) -> Result<PageInfo, BrowserError> {
        // Before the history is read, so the owner's control wins over an edge of the history.
        if actor == Actor::Agent {
            self.agents_may_act()?;
        }
        let history = self.history().await?;
        let current = history["currentIndex"].as_i64().unwrap_or_default();
        let entry = usize::try_from(current + by)
            .ok()
            .and_then(|index| history["entries"].as_array()?.get(index));
        let Some(entry) = entry else {
            let edge = if by < 0 {
                "no previous page"
            } else {
                "no next page"
            };
            return Err(BrowserError::Refused(edge.into()));
        };
        let entry = entry["id"].clone();
        let command = || self.call("Page.navigateToHistoryEntry", json!({"entryId": entry}));
        let what = if by < 0 {
            "going back"
        } else {
            "going forward"
        };
        self.move_in_history(what, timeout, actor, command).await
    }

    /// Sends a history command, then waits for the main frame to commit and load; a later
    /// agent navigation ends the wait at once with `Refused`.
    async fn move_in_history<F>(
        &self,
        what: &str,
        timeout: Duration,
        actor: Actor,
        command: impl FnOnce() -> F,
    ) -> Result<PageInfo, BrowserError>
    where
        F: Future<Output = Result<Value, BrowserError>>,
    {
        let events = self.subscribers.subscribe();
        let deadline = Instant::now() + timeout;
        let (_, replaced) = before(
            deadline,
            self.send_navigation(what, None, actor, command),
            || format!("{what}: no answer within {timeout:?}"),
        )
        .await?;
        let settle = async {
            let late = || format!("{what}: load did not fire within {timeout:?}");
            let loader = before(deadline, self.committed(&events), late).await?;
            if let Some(loader) = loader {
                self.wait_load(&events, &loader, deadline, late).await?;
            }
            let current = self.current(Some(&replaced), actor);
            before(deadline, current, || {
                format!("{what}: no answer within {timeout:?}")
            })
            .await
        };
        smol::future::or(self.until_replaced(&replaced), settle).await
    }

    /// The loader of the next main-frame document, or `None` when nothing will load (a move
    /// inside the document, or a page restored from the back-forward cache).
    async fn committed(&self, events: &Receiver<Event>) -> Result<Option<String>, BrowserError> {
        loop {
            let event = self.next_event(events).await?;
            match event.method.as_str() {
                "Page.frameNavigated" if event.params["frame"]["parentId"].is_null() => {
                    if event.params["type"] == "BackForwardCacheRestore" {
                        return Ok(None);
                    }
                    return Ok(event.params["frame"]["loaderId"]
                        .as_str()
                        .map(str::to_owned));
                }
                "Page.navigatedWithinDocument" if event.params["frameId"] == self.target => {
                    return Ok(None);
                }
                _ => {}
            }
        }
    }

    /// `load` of exactly this document: a lifecycle event carries its loader, `loadEventFired`
    /// does not, and a late one from the previous document must not count.
    async fn wait_load(
        &self,
        events: &Receiver<Event>,
        loader: &str,
        deadline: Instant,
        late: impl FnOnce() -> String,
    ) -> Result<(), BrowserError> {
        let loaded = async {
            loop {
                let event = self.next_event(events).await?;
                if event.method == "Page.lifecycleEvent"
                    && event.params["name"] == "load"
                    && event.params["loaderId"] == loader
                {
                    return Ok(());
                }
            }
        };
        before(deadline, loaded, late).await
    }

    async fn next_event(&self, events: &Receiver<Event>) -> Result<Event, BrowserError> {
        loop {
            let event = events.recv().await.map_err(|_| BrowserError::Closed)?;
            if event.session.as_deref() == Some(self.session.as_str()) {
                return Ok(event);
            }
        }
    }

    /// The current history entry, and for an agent the dialogs dismissed since the previous
    /// agent answer: the owner, who saw the page, leaves them to the agent.
    /// For a navigation's answer, `replaced` is its channel: if a later navigation was sent
    /// meanwhile, the history may already be the later one's, so the answer is refused and the
    /// dialogs stay for the later one's answer.
    async fn current(
        &self,
        replaced: Option<&Receiver<()>>,
        actor: Actor,
    ) -> Result<PageInfo, BrowserError> {
        let history = self.history().await?;
        if replaced.is_some_and(Receiver::is_closed) {
            return Err(self.replaced_error());
        }
        let entry = history["currentIndex"]
            .as_u64()
            .and_then(|index| history["entries"].get(usize::try_from(index).ok()?));
        let field = |key: &str| {
            entry
                .and_then(|e| e[key].as_str())
                .unwrap_or_default()
                .to_owned()
        };
        let (dismissed_dialogs, more_dialogs) = match actor {
            Actor::Agent => lock(&self.dismissed).take(),
            Actor::Owner => (Vec::new(), 0),
        };
        Ok(PageInfo {
            url: field("url"),
            title: field("title"),
            dismissed_dialogs,
            more_dialogs,
        })
    }
}

/// `read`, tried again while it fails with "Not attached to an active page", at most
/// `DETACHED_TRIES` times in all.
async fn retry_detached<T, F>(mut read: impl FnMut() -> F) -> Result<T, BrowserError>
where
    F: Future<Output = Result<T, BrowserError>>,
{
    let mut tries = 1;
    loop {
        match read().await {
            Err(e) if tries < DETACHED_TRIES && is_detached(&e) => {
                tries += 1;
                Timer::after(DETACHED_PAUSE).await;
            }
            answer => return answer,
        }
    }
}

fn is_detached(error: &BrowserError) -> bool {
    matches!(error, BrowserError::Protocol { message, .. } if message.contains("Not attached to an active page"))
}

/// `work`, or `Timeout(what())` at `deadline`.
pub(crate) async fn before<T>(
    deadline: Instant,
    work: impl Future<Output = Result<T, BrowserError>>,
    what: impl FnOnce() -> String,
) -> Result<T, BrowserError> {
    smol::future::or(work, async {
        Timer::at(deadline).await;
        Err(BrowserError::Timeout(what()))
    })
    .await
}

/// The latest agent navigation: its target, and the channel its waits hold.
struct Latest {
    target: String,
    sent: Sender<()>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn detached() -> BrowserError {
        BrowserError::Protocol {
            code: -32000,
            message: "Not attached to an active page".into(),
        }
    }

    /// `read` fails with `errors`, one per try, then answers `Ok(tries)`.
    fn run(errors: Vec<BrowserError>) -> (Result<usize, BrowserError>, usize) {
        let tries = Cell::new(0);
        let result = smol::block_on(retry_detached(|| {
            let n = tries.get();
            tries.set(n + 1);
            let answer = errors.get(n).cloned().map_or(Ok(n + 1), Err);
            async move { answer }
        }));
        (result, tries.get())
    }

    #[test]
    fn a_detached_read_is_tried_again() {
        let (result, tries) = run(vec![detached(), detached()]);
        assert_eq!(result, Ok(3));
        assert_eq!(tries, 3);
    }

    #[test]
    fn a_detached_read_gives_up_after_five_tries() {
        let started = Instant::now();
        let (result, tries) = run(vec![detached(); 9]);
        assert_eq!(result, Err(detached()));
        assert_eq!(tries, 5);
        assert!(started.elapsed() >= Duration::from_millis(200), "it paused");
    }

    #[test]
    fn other_errors_are_not_tried_again() {
        let (result, tries) = run(vec![BrowserError::Closed, detached()]);
        assert_eq!(result, Err(BrowserError::Closed));
        assert_eq!(tries, 1);
    }
}
