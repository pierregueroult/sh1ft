//! One task's browser: Chromium on its pipe, the one page, and the pump that answers what
//! cannot wait (certificate errors, page dialogs, sessions waiting to run), keeps the frames'
//! contexts and hands page events to whoever waits.

use crate::cert;
use crate::dialogs::Dismissed;
use crate::frames::{Frames, WORLD};
use crate::group;
use crate::page::{Page, Viewport};
use crate::queue::Queue;
use crate::record::TaskRecord;
use crate::{BrowserError, Cdp, Event};
use serde_json::{Value, json};
use smol::channel::{Receiver, Sender};
use smol::process::Child;
use smol::{Task, Timer};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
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
    _pump: Task<()>,
}

impl Browser {
    /// Launches Chromium on `profile` (made private by `fleet::prepare`), opens one page with
    /// the certificate rule installed and applies `viewport`. The page's console and requests
    /// go to `record`, the task's, which the page keeps.
    pub async fn start(
        exe: &Path,
        profile: &Path,
        viewport: Viewport,
        record: Arc<TaskRecord>,
    ) -> Result<Browser, BrowserError> {
        crate::fleet::prepare(profile)?;
        let (cdp, child) = Cdp::launch(exe, profile, record.clone())?;
        let pid = child.id();
        let cdp = Arc::new(cdp);
        let (ready_tx, ready) = smol::channel::unbounded();
        let pump = Pump {
            cdp: cdp.clone(),
            subscribers: Subscribers::default(),
            dismissed: Arc::default(),
            frames: Arc::default(),
            ready: ready_tx,
            record: record.clone(),
        };
        let shared = Shared {
            subscribers: pump.subscribers.clone(),
            dismissed: pump.dismissed.clone(),
            frames: pump.frames.clone(),
        };
        let events = cdp.events();
        let pump = smol::spawn(pump.run(events));
        let (closing, closed) = smol::channel::bounded(1);

        let open = async {
            let (target, session) = open_page(&cdp, &ready).await?;
            // A page's main frame has its target's id.
            lock(&shared.frames).set_main(&target);
            record.set_main_session(&session);
            let page = Page::new(
                cdp.clone(),
                session,
                target,
                shared,
                record,
                viewport,
                closed,
            );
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
            _pump: pump,
        })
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
    /// the process: only `close` does (smol reaps a child only while its status is awaited), so
    /// the pid stays ours while the child's lock holds it. From the moment `close` takes it,
    /// this says only what that close saw: false until it has reaped Chromium.
    pub fn exited(&self) -> bool {
        let child = lock(&self.child);
        exited_now(child.is_some(), self.reaped.load(Ordering::Acquire), || {
            group::has_exited(self.pid)
        })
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

/// Whether Chromium has ended: `probe`d by its pid while `held` (the child still in the
/// browser, so not reaped and its pid still ours), else what `close` saw when it reaped it.
/// Once `close` has taken the child, it may reap it at any moment, and the pid may then name
/// another process, even a child of ours.
fn exited_now(held: bool, reaped: bool, probe: impl FnOnce() -> bool) -> bool {
    if held { probe() } else { reaped }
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
    ready: Sender<Ready>,
    /// Counts each dismissed dialog in the bug line.
    record: Arc<TaskRecord>,
}

impl Pump {
    async fn run(self, events: Receiver<Event>) {
        while let Ok(event) = events.recv().await {
            self.handle(event);
        }
    }

    fn handle(&self, event: Event) {
        lock(&self.frames).observe(&event);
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
    /// each request of a chain raises its own error with its own URL. Sent at once, nothing
    /// awaited before it: a commit elsewhere in the page while the error waits makes Chromium
    /// drop it (spike 05), and the frame then stays on its error until it is loaded again.
    fn answer_certificate(&self, event: &Event) {
        let accepted = event.params["requestURL"]
            .as_str()
            .is_some_and(cert::accepted_host);
        let action = if accepted { "continue" } else { "cancel" };
        self.cdp.fire(
            event.session.as_deref(),
            "Security.handleCertificateError",
            json!({"eventId": event.params["eventId"], "action": action}),
        );
    }

    /// Until step 3 brings dialog commands, a dialog is dismissed at once so `load` can fire,
    /// and its message waits for the next answer.
    fn dismiss_dialog(&self, event: &Event) {
        let message = event.params["message"].as_str().unwrap_or_default();
        lock(&self.dismissed).record(message);
        self.record.record_dialogs(1);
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
    use std::os::unix::fs::PermissionsExt;

    fn mode(path: &Path) -> u32 {
        std::fs::metadata(path)
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777
    }

    /// Once `close` has taken the child, it may reap it at any moment, and its pid may then
    /// name another process: only the reap's own answer counts, the pid is never probed.
    #[test]
    fn a_taken_child_is_never_probed_by_its_pid() {
        let probed = std::cell::Cell::new(false);
        let probe = || {
            probed.set(true);
            true
        };
        assert!(!exited_now(false, false, probe), "not reaped yet");
        assert!(
            !probed.get(),
            "the pid was probed after the child was taken"
        );
        assert!(exited_now(false, true, || unreachable!("probed")));
        assert!(exited_now(true, false, || true), "a held child is probed");
        assert!(!exited_now(true, false, || false));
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
            let record = Arc::new(TaskRecord::open(dir.join("counters.json")));
            smol::block_on(Browser::start(&missing, profile, Viewport::DEFAULT, record)).err()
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
