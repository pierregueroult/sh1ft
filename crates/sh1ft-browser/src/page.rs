//! The task browser's page: navigation, history, viewport and screenshots.

use crate::browser::Subscribers;
use crate::dialogs::Dismissed;
use crate::{BrowserError, Cdp, Event, base64, cert};
use serde_json::{Value, json};
use smol::Timer;
use smol::channel::Receiver;
use std::future::Future;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// A refused connection is retried this long at least (a dev server still starting).
const RETRY_REFUSED: Duration = Duration::from_secs(30);
const RETRY_EVERY: Duration = Duration::from_millis(250);
/// For the calls that take no timeout of their own.
const CALL_TIMEOUT: Duration = Duration::from_secs(10);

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

pub struct Page {
    cdp: Arc<Cdp>,
    session: String,
    target: String,
    subscribers: Subscribers,
    dismissed: Arc<Mutex<Dismissed>>,
    viewport: Mutex<Viewport>,
    /// Never receives: it closes when the browser does.
    closed: Receiver<()>,
}

impl Page {
    pub(crate) fn new(
        cdp: Arc<Cdp>,
        session: String,
        target: String,
        subscribers: Subscribers,
        dismissed: Arc<Mutex<Dismissed>>,
        viewport: Viewport,
        closed: Receiver<()>,
    ) -> Page {
        Page {
            cdp,
            session,
            target,
            subscribers,
            dismissed,
            viewport: Mutex::new(viewport),
            closed,
        }
    }

    /// The flat CDP session of the page.
    pub fn session(&self) -> &str {
        &self.session
    }

    /// Navigates, retrying a refused connection every 250 ms for 30 s (or `timeout` if longer),
    /// then waits for `load` within `timeout`.
    pub async fn goto(&self, url: &str, timeout: Duration) -> Result<PageInfo, BrowserError> {
        self.guarded(self.navigate(url, timeout)).await
    }

    pub async fn reload(&self, timeout: Duration) -> Result<PageInfo, BrowserError> {
        self.guarded(self.move_in_history(
            "the reload",
            timeout,
            self.call("Page.reload", json!({})),
        ))
        .await
    }

    /// Fails with `Refused("no previous page")` at the start of the history.
    pub async fn go_back(&self, timeout: Duration) -> Result<PageInfo, BrowserError> {
        self.guarded(self.step(-1, timeout)).await
    }

    /// Fails with `Refused("no next page")` at the end of the history.
    pub async fn go_forward(&self, timeout: Duration) -> Result<PageInfo, BrowserError> {
        self.guarded(self.step(1, timeout)).await
    }

    /// New size in CSS pixels; the scale stays.
    pub async fn resize(&self, width: u32, height: u32) -> Result<(), BrowserError> {
        let scale = self.lock_viewport().scale;
        let viewport = Viewport {
            width,
            height,
            scale,
        };
        self.guarded(self.within_call_timeout("the resize", self.apply_viewport(viewport)))
            .await
    }

    /// A PNG of the viewport, or of the whole page, at the device scale.
    pub async fn screenshot(&self, full_page: bool) -> Result<Vec<u8>, BrowserError> {
        let shot = self.call(
            "Page.captureScreenshot",
            json!({"format": "png", "captureBeyondViewport": full_page}),
        );
        let reply = self
            .guarded(self.within_call_timeout("the screenshot", shot))
            .await?;
        reply["data"]
            .as_str()
            .and_then(base64::decode)
            .ok_or_else(|| BrowserError::Protocol {
                code: 0,
                message: "the screenshot is not base64".into(),
            })
    }

    pub async fn info(&self) -> Result<PageInfo, BrowserError> {
        self.guarded(self.within_call_timeout("the page's address", self.current()))
            .await
    }

    pub(crate) async fn apply_viewport(&self, viewport: Viewport) -> Result<(), BrowserError> {
        self.call(
            "Emulation.setDeviceMetricsOverride",
            json!({
                "width": viewport.width,
                "height": viewport.height,
                "deviceScaleFactor": viewport.scale,
                "mobile": false,
            }),
        )
        .await?;
        *self.lock_viewport() = viewport;
        Ok(())
    }

    fn lock_viewport(&self) -> std::sync::MutexGuard<'_, Viewport> {
        self.viewport.lock().unwrap_or_else(PoisonError::into_inner)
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

    async fn navigate(&self, url: &str, timeout: Duration) -> Result<PageInfo, BrowserError> {
        let retry_for = timeout.max(RETRY_REFUSED);
        let retry_until = Instant::now() + retry_for;
        let (events, loader) = loop {
            // A fresh subscription per attempt: the error pages of refused attempts stay out.
            let events = self.subscribers.subscribe();
            let reply = before(
                Instant::now() + timeout,
                self.call("Page.navigate", json!({"url": url})),
                || format!("{url}: no answer within {timeout:?}"),
            )
            .await?;
            match reply["errorText"].as_str().unwrap_or_default() {
                "" => break (events, reply["loaderId"].as_str().map(str::to_owned)),
                "net::ERR_CONNECTION_REFUSED" if Instant::now() + RETRY_EVERY < retry_until => {
                    Timer::after(RETRY_EVERY).await;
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
        // No loader: a navigation inside the document, which fires no `load`.
        if let Some(loader) = loader {
            self.wait_load(&events, &loader, Instant::now() + timeout, || {
                format!("{url}: load did not fire within {timeout:?}")
            })
            .await?;
        }
        self.current().await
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

    async fn step(&self, by: i64, timeout: Duration) -> Result<PageInfo, BrowserError> {
        let history = self.call("Page.getNavigationHistory", json!({})).await?;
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
        let command = self.call(
            "Page.navigateToHistoryEntry",
            json!({"entryId": entry["id"]}),
        );
        let what = if by < 0 {
            "going back"
        } else {
            "going forward"
        };
        self.move_in_history(what, timeout, command).await
    }

    /// Sends a history command, then waits for the main frame to commit and load.
    async fn move_in_history(
        &self,
        what: &str,
        timeout: Duration,
        command: impl Future<Output = Result<Value, BrowserError>>,
    ) -> Result<PageInfo, BrowserError> {
        let events = self.subscribers.subscribe();
        let deadline = Instant::now() + timeout;
        before(deadline, command, || {
            format!("{what}: no answer within {timeout:?}")
        })
        .await?;
        let late = || format!("{what}: load did not fire within {timeout:?}");
        let loader = before(deadline, self.committed(&events), late).await?;
        if let Some(loader) = loader {
            self.wait_load(&events, &loader, deadline, late).await?;
        }
        self.current().await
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

    /// The current history entry, and the dialogs dismissed since the previous answer.
    async fn current(&self) -> Result<PageInfo, BrowserError> {
        let history = self.call("Page.getNavigationHistory", json!({})).await?;
        let entry = history["currentIndex"]
            .as_u64()
            .and_then(|index| history["entries"].get(usize::try_from(index).ok()?));
        let field = |key: &str| {
            entry
                .and_then(|e| e[key].as_str())
                .unwrap_or_default()
                .to_owned()
        };
        let (dismissed_dialogs, more_dialogs) = self
            .dismissed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        Ok(PageInfo {
            url: field("url"),
            title: field("title"),
            dismissed_dialogs,
            more_dialogs,
        })
    }
}

/// `work`, or `Timeout(what())` at `deadline`.
async fn before<T>(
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
