//! One task's browser: Chromium on its pipe, the one page, and the pump that answers what
//! cannot wait (certificate errors, page dialogs, sessions waiting to run), keeps the frames'
//! contexts and hands page events to whoever waits.

use crate::cert::{self, Requests};
use crate::dialogs::Dismissed;
use crate::frames::{Frames, WORLD};
use crate::group;
use crate::page::{Page, Viewport};
use crate::queue::Queue;
use crate::{BrowserError, Cdp, Event, Recorder};
use serde_json::{Value, json};
use smol::channel::{Receiver, Sender};
use smol::process::Child;
use smol::{Task, Timer};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

/// The password watcher, registered in the `sh1ft` world of every page and iframe session.
const WATCHER: &str = include_str!("watcher.js");

/// The buffers Chromium keeps response bodies in, per page and per response.
const TOTAL_BUFFER: u64 = 50 * 1024 * 1024;
const RESOURCE_BUFFER: u64 = 10 * 1024 * 1024;

/// From the launch until the page is ready.
const START_TIMEOUT: Duration = Duration::from_secs(20);
/// Between `Browser.close` and a kill.
const CLOSE_GRACE: Duration = Duration::from_secs(5);

/// Who acts on the page. While the owner has control, agent commands that act on it (`goto`,
/// `reload`, `go_back`, `go_forward`, `resize`) fail with `OwnerHasControl`; screenshots and
/// reads still work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Control {
    Shared,
    Owner,
}

pub struct Browser {
    cdp: Arc<Cdp>,
    page: Page,
    child: Mutex<Option<Child>>,
    /// Chromium's pid, also the id of the process group its helpers share.
    pid: u32,
    /// Set once `close` has reaped the child.
    reaped: AtomicBool,
    /// Set once `close` has reaped the child and seen its process group empty.
    settled: AtomicBool,
    /// Closed by `close`: every wait of the page races it.
    closing: Sender<()>,
    /// Certificate errors Chromium dropped that the pump recovered.
    recovered: Arc<AtomicU64>,
    _pump: Task<()>,
}

/// Until the task's record exists, page events go nowhere.
struct Unrecorded;

impl Recorder for Unrecorded {
    fn record(&self, _event: &Event) {}
}

impl Browser {
    /// Launches Chromium on `profile` (made private by `fleet::prepare`), opens one page with
    /// the certificate rule installed and applies `viewport`.
    pub async fn start(
        exe: &Path,
        profile: &Path,
        viewport: Viewport,
    ) -> Result<Browser, BrowserError> {
        Browser::start_recording(exe, profile, viewport, Arc::new(Unrecorded)).await
    }

    /// `start`, with the page's console and requests written to `recorder`.
    pub async fn start_recording(
        exe: &Path,
        profile: &Path,
        viewport: Viewport,
        recorder: Arc<dyn Recorder>,
    ) -> Result<Browser, BrowserError> {
        crate::fleet::prepare(profile)?;
        let (cdp, child) = Cdp::launch(exe, profile, recorder)?;
        let pid = child.id();
        let cdp = Arc::new(cdp);
        let (ready_tx, ready) = smol::channel::unbounded();
        let (dropped_tx, dropped) = smol::channel::unbounded();
        let pump = Pump {
            cdp: cdp.clone(),
            subscribers: Subscribers::default(),
            dismissed: Arc::default(),
            frames: Arc::default(),
            requests: Arc::default(),
            recovered: Arc::default(),
            ready: ready_tx,
            dropped: dropped_tx,
        };
        let shared = Shared {
            subscribers: pump.subscribers.clone(),
            dismissed: pump.dismissed.clone(),
            frames: pump.frames.clone(),
        };
        let recovered = pump.recovered.clone();
        let events = cdp.events();
        let pump = smol::spawn(pump.run(events, dropped));
        let (closing, closed) = smol::channel::bounded(1);

        let open = async {
            let (target, session) = open_page(&cdp, &ready).await?;
            // A page's main frame has its target's id.
            lock(&shared.frames).set_main(&target);
            let page = Page::new(cdp.clone(), session, target, shared, viewport, closed);
            page.apply_viewport(viewport).await?;
            Ok(page)
        };
        let page = smol::future::or(open, async {
            Timer::after(START_TIMEOUT).await;
            Err(BrowserError::Timeout("the browser to start".into()))
        })
        .await?;
        Ok(Browser {
            cdp,
            page,
            child: Mutex::new(Some(child)),
            pid,
            reaped: AtomicBool::new(false),
            settled: AtomicBool::new(false),
            closing,
            recovered,
            _pump: pump,
        })
    }

    /// How many certificate errors Chromium dropped while they waited and the pump recovered by
    /// navigating their frame again (spike 05). For tests and diagnostics.
    pub fn recovered_certificate_drops(&self) -> u64 {
        self.recovered.load(Ordering::Relaxed)
    }

    pub fn page(&self) -> &Page {
        &self.page
    }

    pub fn cdp(&self) -> &Cdp {
        &self.cdp
    }

    /// The one queue the page's agent commands and the owner's input go through.
    pub fn queue(&self) -> &Queue {
        self.page.queue()
    }

    pub fn control(&self) -> Control {
        self.page.control()
    }

    pub fn set_control(&self, control: Control) {
        self.page.set_control(control);
    }

    /// Chromium's pid, which is also its process group: its helpers share it. An aid for tests
    /// and for the fleet's diagnostics only: once `exited()` and `close` ran, the pid may belong
    /// to another process, so nothing should signal it.
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// Whether the Chromium process has ended, killed or closed. A caller that finds it ended
    /// starts the task's browser again on the kept profile and says "restarted". It never reaps
    /// the process: only `close` does, so the pid stays ours until then.
    pub fn exited(&self) -> bool {
        self.reaped.load(Ordering::Acquire) || group::has_exited(self.pid)
    }

    /// Whether `close` reaped Chromium and saw no helper of its left: nothing of it can still
    /// write in its profile.
    pub(crate) fn nothing_left(&self) -> bool {
        self.settled.load(Ordering::Acquire)
    }

    /// Every call in flight or to come, through `page()`, `cdp()` or `queue()`, answers `Closed`
    /// at once and the screencast's frames end; Chromium is asked to close, then killed if it
    /// still runs after 5 s. Right after it is reaped, its helpers get 5 s to go before they
    /// are killed too (see `group`).
    pub async fn close(&self) {
        self.page.queue().close();
        self.page.end_relay();
        // Queued before the shut, so the writer still sends it.
        self.cdp.fire(None, "Browser.close", json!({}));
        self.cdp.shut();
        self.closing.close();
        let child = lock(&self.child).take();
        let Some(mut child) = child else {
            return;
        };
        let exited = smol::future::or(async { child.status().await.is_ok() }, async {
            Timer::after(CLOSE_GRACE).await;
            false
        })
        .await;
        let reaped = exited || {
            let _ = child.kill();
            child.status().await.is_ok()
        };
        self.reaped.store(reaped, Ordering::Release);
        let settled = reaped && group::settle(self.pid).await;
        self.settled.store(settled, Ordering::Release);
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Attaches to every page as it appears, opens ours and closes the blank one Chromium starts
/// with. Returns our page's target and session once its rule is installed.
async fn open_page(cdp: &Cdp, ready: &Receiver<Ready>) -> Result<(String, String), BrowserError> {
    cdp.call(
        None,
        "Target.setAutoAttach",
        json!({"autoAttach": true, "waitForDebuggerOnStart": false, "flatten": true}),
    )
    .await?;
    let created = cdp
        .call(None, "Target.createTarget", json!({"url": "about:blank"}))
        .await?;
    let target = text(&created, "targetId")?;
    let session = loop {
        let attached = ready.recv().await.map_err(|_| BrowserError::Closed)?;
        if attached.target == target {
            attached.installed?;
            break attached.session;
        }
    };
    let targets = cdp.call(None, "Target.getTargets", json!({})).await?;
    let others = targets["targetInfos"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|t| t["type"] == "page" && t["targetId"] != target.as_str());
    for other in others {
        cdp.fire(
            None,
            "Target.closeTarget",
            json!({"targetId": other["targetId"]}),
        );
    }
    Ok((target, session))
}

fn text(value: &Value, key: &str) -> Result<String, BrowserError> {
    value[key]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| BrowserError::Protocol {
            code: 0,
            message: format!("no {key} in {value}"),
        })
}

/// A page session whose certificate rule and events are set up, or why not.
struct Ready {
    target: String,
    session: String,
    installed: Result<(), BrowserError>,
}

/// What a session shows: a page gets the certificate rule, an iframe does not (its session
/// refuses the `Security` domain; Chromium raises its certificate errors on the page's session,
/// spike 05).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SessionKind {
    Page,
    Iframe,
}

/// Before anything loads in a page or iframe session: certificate errors come to us (page only;
/// `Security.enable` first, the browser session refuses the override), dialogs, lifecycle events,
/// the password watcher's world, contexts, the console and requests; then its own iframes and
/// workers attach, waiting for us.
async fn install(cdp: &Cdp, session: &str, kind: SessionKind) -> Result<(), BrowserError> {
    let s = Some(session);
    if kind == SessionKind::Page {
        cdp.call(s, "Security.enable", json!({})).await?;
        cdp.call(
            s,
            "Security.setOverrideCertificateErrors",
            json!({"override": true}),
        )
        .await?;
    }
    cdp.call(s, "Page.enable", json!({})).await?;
    cdp.call(
        s,
        "Page.setLifecycleEventsEnabled",
        json!({"enabled": true}),
    )
    .await?;
    cdp.call(
        s,
        "Page.addScriptToEvaluateOnNewDocument",
        json!({"source": WATCHER, "worldName": WORLD}),
    )
    .await?;
    cdp.call(s, "Runtime.enable", json!({})).await?;
    cdp.call(s, "Log.enable", json!({})).await?;
    cdp.call(
        s,
        "Network.enable",
        json!({"maxTotalBufferSize": TOTAL_BUFFER, "maxResourceBufferSize": RESOURCE_BUFFER}),
    )
    .await?;
    cdp.call(
        s,
        "Target.setAutoAttach",
        json!({"autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true}),
    )
    .await?;
    Ok(())
}

/// What the pump keeps up to date for the page.
pub(crate) struct Shared {
    pub(crate) subscribers: Subscribers,
    pub(crate) dismissed: Arc<Mutex<Dismissed>>,
    pub(crate) frames: Arc<Mutex<Frames>>,
}

/// The only reader of `Cdp::events()`.
struct Pump {
    cdp: Arc<Cdp>,
    subscribers: Subscribers,
    dismissed: Arc<Mutex<Dismissed>>,
    frames: Arc<Mutex<Frames>>,
    requests: Arc<Mutex<Requests>>,
    recovered: Arc<AtomicU64>,
    ready: Sender<Ready>,
    /// The tasks that await a certificate answer report a dropped error here.
    dropped: Sender<Dropped>,
}

/// A certificate error Chromium dropped while it waited (a commit elsewhere in the page cancels
/// the waiting request, spike 05), on its page's session.
struct Dropped {
    page: String,
    url: String,
}

enum Next {
    Event(Event),
    Dropped(Dropped),
}

impl Pump {
    async fn run(self, events: Receiver<Event>, dropped: Receiver<Dropped>) {
        loop {
            let next = smol::future::or(async { events.recv().await.map(Next::Event) }, async {
                dropped.recv().await.map(Next::Dropped)
            })
            .await;
            match next {
                Ok(Next::Event(event)) => self.handle(event),
                Ok(Next::Dropped(dropped)) => {
                    // The reader queues every event before it hands a reply over: once the
                    // queue is empty, the requests are as new as the reply.
                    while let Ok(event) = events.try_recv() {
                        self.handle(event);
                    }
                    self.recover(dropped);
                }
                Err(_) => return,
            }
        }
    }

    fn handle(&self, event: Event) {
        lock(&self.frames).observe(&event);
        lock(&self.requests).observe(&event);
        match event.method.as_str() {
            "Target.attachedToTarget" => self.attached(&event),
            "Security.certificateError" => self.answer_certificate(&event),
            "Page.javascriptDialogOpening" => self.dismiss_dialog(&event),
            _ => {}
        }
        if event.session.is_some() {
            self.subscribers.publish(&event);
        }
    }

    /// Installs a page or an iframe, then lets the session run; any other target (a worker, a
    /// service worker) only runs. In a task of its own, so the pump keeps answering meanwhile.
    fn attached(&self, event: &Event) {
        let info = &event.params["targetInfo"];
        let (Some(session), Some(target)) = (
            event.params["sessionId"].as_str(),
            info["targetId"].as_str(),
        ) else {
            return;
        };
        let kind = match info["type"].as_str() {
            Some("page") => Some(SessionKind::Page),
            Some("iframe") => Some(SessionKind::Iframe),
            _ => None,
        };
        let (cdp, ready) = (self.cdp.clone(), self.ready.clone());
        let (session, target) = (session.to_owned(), target.to_owned());
        smol::spawn(async move {
            let installed = match kind {
                Some(kind) => Some((kind, install(&cdp, &session, kind).await)),
                None => None,
            };
            // Also when the install failed: a session left waiting would hang its target.
            let _ = cdp
                .call(Some(&session), "Runtime.runIfWaitingForDebugger", json!({}))
                .await;
            if let Some((SessionKind::Page, installed)) = installed {
                // Nobody waits for a page opened after the start.
                let _ = ready.try_send(Ready {
                    target,
                    session,
                    installed,
                });
            }
        })
        .detach();
    }

    /// `continue` only for the exact local hosts, `cancel` for any other, redirects included:
    /// each request of a chain raises its own error with its own URL. An accepted answer is sent
    /// with nothing awaited before it; its reply is awaited in a task of its own, which hands the
    /// error back to the pump if Chromium dropped it meanwhile.
    fn answer_certificate(&self, event: &Event) {
        let session = event.session.as_deref();
        let url = event.params["requestURL"]
            .as_str()
            .filter(|url| cert::accepted_host(url));
        let action = if url.is_some() { "continue" } else { "cancel" };
        let params = json!({"eventId": event.params["eventId"], "action": action});
        let (Some(page), Some(url)) = (session, url) else {
            self.cdp
                .fire(session, "Security.handleCertificateError", params);
            return;
        };
        let answered = self
            .cdp
            .call(Some(page), "Security.handleCertificateError", params);
        let report = self.dropped.clone();
        let dropped = Dropped {
            page: page.to_owned(),
            url: url.to_owned(),
        };
        smol::spawn(async move {
            if let Err(BrowserError::Protocol { message, .. }) = answered.await
                && message.starts_with("Unknown event id")
            {
                let _ = report.try_send(dropped);
            }
        })
        .detach();
    }

    /// Navigates the dropped error's frame again, once, on the page's session; the pump decides
    /// on requests it has caught up with, the reply is awaited in a task of its own.
    fn recover(&self, dropped: Dropped) {
        let Dropped { page, url } = dropped;
        let Some(frame) = lock(&self.requests).replay(&page, &url) else {
            return;
        };
        let navigated = self.cdp.call(
            Some(&page),
            "Page.navigate",
            json!({"url": url, "frameId": frame}),
        );
        let recovered = self.recovered.clone();
        smol::spawn(async move {
            if navigated
                .await
                .is_ok_and(|reply| reply.get("errorText").is_none())
            {
                recovered.fetch_add(1, Ordering::Relaxed);
            }
        })
        .detach();
    }

    /// Until step 3 brings dialog commands, a dialog is dismissed at once so `load` can fire,
    /// and its message waits for the next answer.
    fn dismiss_dialog(&self, event: &Event) {
        let message = event.params["message"].as_str().unwrap_or_default();
        lock(&self.dismissed).record(message);
        self.cdp.fire(
            event.session.as_deref(),
            "Page.handleJavaScriptDialog",
            json!({"accept": false}),
        );
    }
}

/// The pump ended (Chromium is gone) or was dropped with the browser: waits end with `Closed`.
impl Drop for Pump {
    fn drop(&mut self) {
        self.subscribers.end();
    }
}

/// Session events for every wait in progress: each wait has its own unbounded channel, opened
/// before its command is sent and dropped when it ends, so nothing piles up between commands.
#[derive(Clone, Default)]
pub(crate) struct Subscribers(Arc<Mutex<Senders>>);

#[derive(Default)]
struct Senders {
    open: Vec<Sender<Event>>,
    ended: bool,
}

impl Subscribers {
    /// Once the pump has ended, the channel comes back already closed.
    pub(crate) fn subscribe(&self) -> Receiver<Event> {
        let (tx, rx) = smol::channel::unbounded();
        let mut senders = lock(&self.0);
        if !senders.ended {
            senders.open.push(tx);
        }
        rx
    }

    fn publish(&self, event: &Event) {
        lock(&self.0)
            .open
            .retain(|tx| tx.try_send(event.clone()).is_ok());
    }

    fn end(&self) {
        let mut senders = lock(&self.0);
        senders.ended = true;
        senders.open.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cdp::fake::{Peer, connected};
    use std::os::unix::fs::PermissionsExt;

    const DROPPED: &str = "https://localhost:8443/a";

    /// A pump on a fake Chromium where page `P` (main frame `T`) asked for `DROPPED`, whose
    /// certificate error is answered `Unknown event id`, the `newer` frame requests just before
    /// that answer. The pump runs on a thread of its own and is held behind the frames' lock
    /// while they arrive, so it is still behind when the reply is handed over. Returns the
    /// `Page.navigate` sent, if any.
    fn replay_after(newer: &[&str]) -> Option<Value> {
        let (cdp, mut peer) = connected();
        let cdp = Arc::new(cdp);
        let (ready, _ready) = smol::channel::unbounded();
        let (report, dropped) = smol::channel::unbounded();
        let frames = Arc::<Mutex<Frames>>::default();
        let pump = Pump {
            cdp: cdp.clone(),
            subscribers: Subscribers::default(),
            dismissed: Arc::default(),
            frames: frames.clone(),
            requests: Arc::default(),
            recovered: Arc::default(),
            ready,
            dropped: report,
        };
        let events = cdp.events();
        std::thread::spawn(move || smol::block_on(pump.run(events, dropped)));
        let requested = |url: &str| {
            json!({"method": "Page.frameRequestedNavigation", "sessionId": "P",
                "params": {"frameId": "T", "url": url, "reason": "scriptInitiated"}})
        };
        let answer = smol::block_on(async {
            peer.send(json!({"method": "Target.attachedToTarget", "params": {
                "sessionId": "P", "targetInfo": {"targetId": "T", "type": "page"}}}))
                .await;
            peer.send(requested(DROPPED)).await;
            peer.send(
                json!({"method": "Security.certificateError", "sessionId": "P",
                "params": {"eventId": 1, "requestURL": DROPPED}}),
            )
            .await;
            next_command(&mut peer, "Security.handleCertificateError")
                .await
                .expect("the answer")
        });
        // The pump stops on the first event, the rest queued behind it.
        let mut burst = vec![json!({"method": "Page.lifecycleEvent", "sessionId": "P",
            "params": {"frameId": "T", "name": "networkIdle"}})];
        burst.extend(newer.iter().map(|url| requested(url)));
        burst.push(json!({"id": answer["id"], "sessionId": "P",
            "error": {"code": -32000, "message": "Unknown event id"}}));
        let held = lock(&frames);
        smol::block_on(peer.send_all(&burst));
        std::thread::sleep(Duration::from_millis(200));
        drop(held);
        smol::block_on(next_command(&mut peer, "Page.navigate"))
            .map(|navigate| navigate["params"].clone())
    }

    /// The next command named `method` within 500 ms, others skipped.
    async fn next_command(peer: &mut Peer, method: &str) -> Option<Value> {
        let found = async {
            loop {
                let command = peer.command().await;
                if command["method"] == method {
                    return Some(command);
                }
            }
        };
        smol::future::or(found, async {
            Timer::after(Duration::from_millis(500)).await;
            None
        })
        .await
    }

    #[test]
    fn a_dropped_error_is_replayed_on_its_frame() {
        assert_eq!(
            replay_after(&[]),
            Some(json!({"url": DROPPED, "frameId": "T"}))
        );
    }

    /// The answer's reply comes after the events queued before it: a newer request of the frame
    /// wins, even when the pump has not read it yet when the reply arrives.
    #[test]
    fn a_newer_request_queued_before_the_drop_wins() {
        assert_eq!(replay_after(&["https://localhost:8443/b"]), None);
    }

    fn mode(path: &Path) -> u32 {
        std::fs::metadata(path)
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777
    }

    /// Without a Chromium to run, `start` fails after the profile is prepared.
    #[test]
    fn the_profile_is_private_whether_new_or_not() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/sh1ft-browser-tests")
            .join(format!("profile-mode-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let missing = dir.join("no-chromium");
        let new = dir.join("Hôtel Brumelonde/profile");
        let start = |profile: &Path| {
            smol::block_on(Browser::start(&missing, profile, Viewport::DEFAULT)).err()
        };

        assert!(matches!(start(&new), Some(BrowserError::Launch(_))));
        assert_eq!(mode(&new), 0o700);

        let existing = dir.join("existing");
        std::fs::create_dir_all(&existing).expect("existing");
        std::fs::set_permissions(&existing, std::fs::Permissions::from_mode(0o755)).expect("0755");
        assert!(matches!(start(&existing), Some(BrowserError::Launch(_))));
        assert_eq!(mode(&existing), 0o700);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
